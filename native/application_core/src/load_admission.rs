// SPDX-License-Identifier: GPL-3.0-or-later

//! File-only native-load manifest admission and source-identity ownership (#664, OURS policy).
//!
//! Reuses `narwhal-document-core` (`unpack`) rather than a second container codec,
//! owns private extraction cleanup, enforces canonical manifest and exact member-set
//! admission, and guards source identity between `prepare` and `check_source`.
//! Existing OCCT validation and document hydration remain separate host services.

use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub const ABI_VERSION: u32 = 1;
pub const HEADER_PREFIX_SIZE: usize = 56;
pub const MEMBER_PREFIX_SIZE: usize = 72;
pub const KIND_MASTER_MEMBER: u32 = 1;
const TOKEN_OFFSET: usize = 8;

pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const INVALID: i32 = 3;
pub const LIMIT: i32 = 5;
pub const CORRUPT: i32 = 6;
pub const PANIC: i32 = 7;
pub const POISONED: i32 = 8;
pub const SOURCE_CHANGED: i32 = 14;
pub const BUSY: i32 = 15;
pub const TOOL_UNAVAILABLE: i32 = 16;

// OURS: bounded admission limits for load admission.
const MAX_PATH_BYTES: usize = 8192;
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
const MAX_MASTERS: usize = 10_000;
const MAX_OCCT_VERSION_CHARS: usize = 128;
const MAX_MASTER_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TOTAL_EXACT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_ADMISSIONS: usize = 256;
const MAX_MEMBERS_BYTES: usize = 64 * 1024 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const PROBE_MAX_OUTPUT: usize = 4096;
const UNPACK_TIMEOUT: Duration = Duration::from_secs(300);
const UNPACK_MAX_OUTPUT: usize = 65536;
const DOCUMENT_CORE_PROTOCOL: &str = "narwhal-document-core 1";
const FORMAT_NAME: &str = "Narwhal 3D Document";
const DOCUMENT_MEMBER: &str = "document.3dm";
const MASTER_ENCODING: &str = "OCCT BinTools";
const SUMMARY_CODEC: &str = "schema1-v1";

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// v1 prepare request. Begins with `abi_version`/`record_size`; path fields are
/// explicit UTF-8 byte spans (no NUL terminator required or permitted).
#[repr(C)]
pub struct LoadAdmissionPrepareV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub current_bintools_format: u32,
    pub flags: u32,
    pub source_path: *const u8,
    pub source_path_len: u64,
    pub document_core_path: *const u8,
    pub document_core_path_len: u64,
}

// SAFETY: plain-data FFI descriptor; raw pointers are validated and copied on the
// calling thread before any background or state use.
unsafe impl Send for LoadAdmissionPrepareV1 {}
// SAFETY: same as above.
unsafe impl Sync for LoadAdmissionPrepareV1 {}

const PREPARE_SIZE: u32 = std::mem::size_of::<LoadAdmissionPrepareV1>() as u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: i128,
    changed: i128,
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create() -> Result<Self, i32> {
        let base = std::path::absolute(std::env::temp_dir()).map_err(|_| TOOL_UNAVAILABLE)?;
        let pid = std::process::id();
        for _ in 0..64 {
            let seq = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let candidate = base.join(format!("narwhal-load-admission-{pid}-{seq}"));
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(TOOL_UNAVAILABLE),
            }
        }
        Err(TOOL_UNAVAILABLE)
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn cleanup(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

struct AdmissionData {
    source_path: PathBuf,
    stamp: FileStamp,
    serialized: Arc<[u8]>,
}

struct AdmissionEntry {
    data: Arc<AdmissionData>,
    temp_dir: Option<TempDirGuard>,
    active_readers: usize,
    closing: bool,
    releasing: bool,
}

struct AdmissionStore {
    next_token: u64,
    in_flight: usize,
    entries: HashMap<u64, AdmissionEntry>,
}

static ADMISSIONS: OnceLock<Mutex<AdmissionStore>> = OnceLock::new();

fn admissions() -> Result<std::sync::MutexGuard<'static, AdmissionStore>, i32> {
    ADMISSIONS
        .get_or_init(|| {
            Mutex::new(AdmissionStore {
                next_token: 1,
                in_flight: 0,
                entries: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| POISONED)
}

struct InFlightPermit {
    committed: bool,
}

impl InFlightPermit {
    fn acquire() -> Result<Self, i32> {
        let mut store = admissions()?;
        let total = store
            .entries
            .len()
            .checked_add(store.in_flight)
            .ok_or(LIMIT)?;
        if total >= MAX_ADMISSIONS {
            return Err(LIMIT);
        }
        store.in_flight = store.in_flight.checked_add(1).ok_or(LIMIT)?;
        Ok(Self { committed: false })
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for InFlightPermit {
    fn drop(&mut self) {
        if !self.committed
            && let Ok(mut store) = admissions()
        {
            store.in_flight = store.in_flight.saturating_sub(1);
        }
    }
}

struct ReaderLease {
    token: u64,
}

impl ReaderLease {
    fn acquire(token: u64) -> Result<(Self, Arc<AdmissionData>), i32> {
        if token == 0 {
            return Err(ABSENT);
        }
        let mut store = admissions()?;
        let entry = store.entries.get_mut(&token).ok_or(ABSENT)?;
        if entry.closing {
            return Err(ABSENT);
        }
        entry.active_readers = entry.active_readers.checked_add(1).ok_or(LIMIT)?;
        let data = Arc::clone(&entry.data);
        Ok((Self { token }, data))
    }
}

impl Drop for ReaderLease {
    fn drop(&mut self) {
        if let Ok(mut store) = admissions()
            && let Some(entry) = store.entries.get_mut(&self.token)
        {
            entry.active_readers = entry.active_readers.saturating_sub(1);
        }
    }
}

#[cfg(unix)]
fn open_regular_nonblocking(path: &Path) -> io::Result<File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK avoids blocking on a FIFO before fstat verifies S_ISREG.
        options.custom_flags(0o4_000);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let pre = fs::metadata(path)?;
        if !pre.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok(file)
}

#[cfg(unix)]
fn stamp_file(file: &File) -> io::Result<FileStamp> {
    use std::os::unix::fs::MetadataExt;
    let data = file.metadata()?;
    if !data.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let nanos = |seconds: i64, rest: i64| i128::from(seconds) * 1_000_000_000 + i128::from(rest);
    Ok(FileStamp {
        device: data.dev(),
        inode: data.ino(),
        size: data.size(),
        modified: nanos(data.mtime(), data.mtime_nsec()),
        changed: nanos(data.ctime(), data.ctime_nsec()),
    })
}

#[cfg(windows)]
mod windows_stamp {
    use std::ffi::c_void;
    #[repr(C)]
    #[derive(Default)]
    pub struct BasicInfo {
        pub creation: i64,
        pub access: i64,
        pub write: i64,
        pub change: i64,
        pub attributes: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    pub struct FileInfo {
        pub attributes: u32,
        pub times: [u32; 6],
        pub volume: u32,
        pub size: [u32; 2],
        pub links: u32,
        pub index: [u32; 2],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetFileInformationByHandleEx(
            file: *mut c_void,
            class: i32,
            info: *mut c_void,
            size: u32,
        ) -> i32;
        pub fn GetFileInformationByHandle(file: *mut c_void, info: *mut FileInfo) -> i32;
    }
}

#[cfg(windows)]
fn stamp_file(file: &File) -> io::Result<FileStamp> {
    use std::os::windows::io::AsRawHandle;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut basic = windows_stamp::BasicInfo::default();
    let mut info = windows_stamp::FileInfo::default();
    let handle = file.as_raw_handle();
    // SAFETY: live file HANDLE and properly sized, exclusively borrowed output structs.
    let ok = unsafe {
        windows_stamp::GetFileInformationByHandleEx(
            handle,
            0,
            std::ptr::from_mut(&mut basic).cast(),
            std::mem::size_of::<windows_stamp::BasicInfo>() as u32,
        ) != 0
            && windows_stamp::GetFileInformationByHandle(handle, &mut info) != 0
    };
    if !ok {
        return Err(io::Error::last_os_error());
    }
    let wide = |pair: [u32; 2]| u64::from(pair[0]) << 32 | u64::from(pair[1]);
    Ok(FileStamp {
        device: u64::from(info.volume),
        inode: wide(info.index),
        size: wide(info.size),
        modified: i128::from(basic.write),
        changed: i128::from(basic.change),
    })
}

#[cfg(not(any(unix, windows)))]
fn stamp_file(file: &File) -> io::Result<FileStamp> {
    let data = file.metadata()?;
    if !data.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let modified = match data.modified() {
        Ok(time) => match time.duration_since(std::time::UNIX_EPOCH) {
            Ok(dur) => i128::try_from(dur.as_nanos())
                .map_err(|_| io::Error::other("timestamp overflow"))?,
            Err(_) => 0,
        },
        Err(_) => 0,
    };
    Ok(FileStamp {
        device: 0,
        inode: 0,
        size: data.len(),
        modified,
        changed: 0,
    })
}

fn open_and_stamp_path(path: &Path) -> io::Result<(File, FileStamp)> {
    #[cfg(unix)]
    let file = open_regular_nonblocking(path)?;
    #[cfg(not(unix))]
    let file = File::open(path)?;
    let stamp = stamp_file(&file)?;
    Ok((file, stamp))
}

fn stamp_path(path: &Path) -> io::Result<FileStamp> {
    let (_file, stamp) = open_and_stamp_path(path)?;
    Ok(stamp)
}

fn resolve_canonical_no_unc(path: &Path) -> io::Result<PathBuf> {
    let real = path.canonicalize()?;
    #[cfg(windows)]
    {
        let text = real.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{rest}")));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(rest));
        }
    }
    Ok(real)
}

fn read_bounded_stream<R: Read>(mut reader: R, cap: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let take = cap.saturating_sub(out.len()).min(n);
                if let Some(slice) = buf.get(..take) {
                    out.extend_from_slice(slice);
                }
                if out.len() >= cap {
                    // Drain remaining bytes without storing so child does not block on pipe.
                    while matches!(reader.read(&mut buf), Ok(1..)) {}
                    break;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    out
}

struct BoundedOutput {
    success: bool,
    stdout: Vec<u8>,
}

fn run_bounded_command(
    program: &Path,
    args: &[&std::ffi::OsStr],
    timeout: Duration,
    max_output: usize,
) -> Result<BoundedOutput, i32> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| TOOL_UNAVAILABLE)?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_handle =
        stdout_pipe.map(|r| thread::spawn(move || read_bounded_stream(r, max_output)));
    let stderr_handle =
        stderr_pipe.map(|r| thread::spawn(move || read_bounded_stream(r, max_output)));

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if let Some(h) = stderr_handle {
        let _ = h.join();
    }

    match status {
        Some(exit) => Ok(BoundedOutput {
            success: exit.success(),
            stdout,
        }),
        None => Err(TOOL_UNAVAILABLE),
    }
}

fn document_core_binary_name() -> &'static str {
    if cfg!(windows) {
        "narwhal-document-core.exe"
    } else {
        "narwhal-document-core"
    }
}

fn verify_document_core(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let arg = std::ffi::OsStr::new("--version");
    let Ok(out) = run_bounded_command(path, &[arg], PROBE_TIMEOUT, PROBE_MAX_OUTPUT) else {
        return false;
    };
    out.success
        && std::str::from_utf8(&out.stdout).is_ok_and(|s| s.trim() == DOCUMENT_CORE_PROTOCOL)
}

fn resolve_document_core(explicit: Option<&str>) -> Result<PathBuf, i32> {
    if let Some(raw) = explicit {
        let candidate = std::path::absolute(Path::new(raw)).map_err(|_| TOOL_UNAVAILABLE)?;
        return if verify_document_core(&candidate) {
            Ok(candidate)
        } else {
            Err(TOOL_UNAVAILABLE)
        };
    }
    if let Some(env_path) = std::env::var_os("NARWHAL_DOCUMENT_CORE")
        && !env_path.is_empty()
    {
        let candidate = std::path::absolute(Path::new(&env_path)).map_err(|_| TOOL_UNAVAILABLE)?;
        return if verify_document_core(&candidate) {
            Ok(candidate)
        } else {
            Err(TOOL_UNAVAILABLE)
        };
    }
    let name = document_core_binary_name();
    let platform = if cfg!(windows) {
        "windows-x86_64"
    } else {
        "linux-x86_64"
    };
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join(name));
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join(name));
        }
        let mut ancestor = Some(dir);
        for _ in 0..5 {
            let Some(root) = ancestor else {
                break;
            };
            candidates.push(root.join("narwhal3d").join("native").join(name));
            candidates.push(root.join("runtime").join(platform).join("bin").join(name));
            candidates.push(
                root.join("artifacts")
                    .join("document-core")
                    .join(platform)
                    .join(name),
            );
            candidates.push(
                root.join("native")
                    .join("document_core")
                    .join("target")
                    .join("release")
                    .join(name),
            );
            candidates.push(
                root.join("native")
                    .join("document_core")
                    .join("target")
                    .join("debug")
                    .join(name),
            );
            ancestor = root.parent();
        }
    }
    for candidate in candidates {
        if let Ok(abs) = std::path::absolute(&candidate)
            && verify_document_core(&abs)
        {
            return Ok(abs);
        }
    }
    Err(TOOL_UNAVAILABLE)
}

fn read_manifest_bytes(path: &Path) -> Result<Vec<u8>, i32> {
    let meta = fs::symlink_metadata(path).map_err(|_| INVALID)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(INVALID);
    }
    if meta.len() > MAX_MANIFEST_BYTES {
        return Err(LIMIT);
    }
    let file = File::open(path).map_err(|_| INVALID)?;
    let opened_meta = file.metadata().map_err(|_| INVALID)?;
    if !opened_meta.is_file() {
        return Err(INVALID);
    }
    if opened_meta.len() > MAX_MANIFEST_BYTES {
        return Err(LIMIT);
    }
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(LIMIT);
    }
    Ok(bytes)
}

struct MasterRecord {
    object_id: [u8; 16],
    sha256: [u8; 32],
    member: String,
}

struct ParsedManifest {
    schema: u32,
    bintools_format: u32,
    occt_version: String,
    masters: Vec<MasterRecord>,
    expected_members: BTreeSet<String>,
}

fn parse_uuid_bytes(raw: &str) -> Option<([u8; 16], String)> {
    if raw.len() != 36 {
        return None;
    }
    let bytes = raw.as_bytes();
    for &dash in &[8usize, 13, 18, 23] {
        if bytes.get(dash).copied() != Some(b'-') {
            return None;
        }
    }
    let mut out = [0u8; 16];
    let mut out_idx = 0usize;
    let mut i = 0usize;
    while i < 36 {
        if matches!(i, 8 | 13 | 18 | 23) {
            i += 1;
            continue;
        }
        let hi = hex_nibble(bytes.get(i).copied()?, true)?;
        let lo = hex_nibble(bytes.get(i + 1).copied()?, true)?;
        let slot = out.get_mut(out_idx)?;
        *slot = (hi << 4) | lo;
        out_idx += 1;
        i += 2;
    }
    if out == [0u8; 16] {
        return None;
    }
    Some((out, raw.to_ascii_lowercase()))
}

fn hex_nibble(byte: u8, allow_upper: bool) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' if allow_upper => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_sha256_lower_hex(raw: &str) -> Option<[u8; 32]> {
    if raw.len() != 64 {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = [0u8; 32];
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes.get(idx * 2).copied()?, false)?;
        let lo = hex_nibble(bytes.get(idx * 2 + 1).copied()?, false)?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

fn parse_manifest(bytes: &[u8], current_bintools_format: u32) -> Result<ParsedManifest, i32> {
    let text = std::str::from_utf8(bytes).map_err(|_| INVALID)?;
    let root: Value = serde_json::from_str(text).map_err(|_| INVALID)?;
    let obj = root.as_object().ok_or(INVALID)?;

    if obj.get("format").and_then(Value::as_str) != Some(FORMAT_NAME) {
        return Err(INVALID);
    }
    let schema_u64 = obj.get("schema").and_then(Value::as_u64).ok_or(INVALID)?;
    if !matches!(schema_u64, 1 | 2) {
        return Err(INVALID);
    }
    if obj.get("document_member").and_then(Value::as_str) != Some(DOCUMENT_MEMBER) {
        return Err(INVALID);
    }
    if obj.get("master_encoding").and_then(Value::as_str) != Some(MASTER_ENCODING) {
        return Err(INVALID);
    }
    if let Some(codec) = obj.get("summary_codec")
        && codec.as_str() != Some(SUMMARY_CODEC)
    {
        return Err(INVALID);
    }
    let occt_version = obj
        .get("occt_version")
        .and_then(Value::as_str)
        .ok_or(INVALID)?;
    let occt_chars = occt_version.chars().count();
    if occt_chars == 0 || occt_chars > MAX_OCCT_VERSION_CHARS {
        return Err(INVALID);
    }
    let bintools_u64 = obj
        .get("bintools_format")
        .and_then(Value::as_u64)
        .ok_or(INVALID)?;
    if !matches!(bintools_u64, 1..=4) || bintools_u64 > u64::from(current_bintools_format) {
        return Err(INVALID);
    }
    let masters_arr = obj
        .get("masters")
        .and_then(Value::as_array)
        .ok_or(INVALID)?;
    if masters_arr.len() > MAX_MASTERS {
        return Err(LIMIT);
    }

    let mut seen_ids = HashSet::with_capacity(masters_arr.len());
    let mut masters = Vec::with_capacity(masters_arr.len());
    let mut expected_members = BTreeSet::new();
    expected_members.insert("manifest.json".to_string());
    expected_members.insert(DOCUMENT_MEMBER.to_string());

    for item in masters_arr {
        let rec = item.as_object().ok_or(INVALID)?;
        let raw_id = rec
            .get("object_id")
            .and_then(Value::as_str)
            .ok_or(INVALID)?;
        let (object_id, canonical_uuid) = parse_uuid_bytes(raw_id).ok_or(INVALID)?;
        if !seen_ids.insert(object_id) {
            return Err(INVALID);
        }
        let expected_member = format!("masters/{canonical_uuid}.brep");
        let member = rec.get("member").and_then(Value::as_str).ok_or(INVALID)?;
        if member != expected_member {
            return Err(INVALID);
        }
        let raw_sha = rec.get("sha256").and_then(Value::as_str).ok_or(INVALID)?;
        let sha256 = parse_sha256_lower_hex(raw_sha).ok_or(INVALID)?;
        expected_members.insert(expected_member.clone());
        masters.push(MasterRecord {
            object_id,
            sha256,
            member: expected_member,
        });
    }

    Ok(ParsedManifest {
        schema: schema_u64 as u32,
        bintools_format: bintools_u64 as u32,
        occt_version: occt_version.to_owned(),
        masters,
        expected_members,
    })
}

fn collect_actual_members(payload_dir: &Path) -> Result<BTreeSet<String>, i32> {
    let mut actual = BTreeSet::new();
    let mut pending: Vec<(PathBuf, String)> = vec![(payload_dir.to_path_buf(), String::new())];
    let mut visited: usize = 0;
    let mut total_master_bytes: u64 = 0;
    let max_visited = MAX_MASTERS * 2 + 64;

    while let Some((dir, rel_prefix)) = pending.pop() {
        let entries = fs::read_dir(&dir).map_err(|_| TOOL_UNAVAILABLE)?;
        for entry in entries {
            visited = visited.checked_add(1).ok_or(LIMIT)?;
            if visited > max_visited {
                return Err(LIMIT);
            }
            let entry = entry.map_err(|_| TOOL_UNAVAILABLE)?;
            let name = entry.file_name();
            let name_str = name.to_str().ok_or(INVALID)?;
            if name_str.is_empty()
                || name_str == "."
                || name_str == ".."
                || name_str.contains('/')
                || name_str.contains('\\')
                || name_str.contains('\0')
            {
                return Err(INVALID);
            }
            let rel = if rel_prefix.is_empty() {
                name_str.to_owned()
            } else {
                format!("{rel_prefix}/{name_str}")
            };
            let full_path = entry.path();
            let meta = fs::symlink_metadata(&full_path).map_err(|_| TOOL_UNAVAILABLE)?;
            let ft = meta.file_type();
            if ft.is_symlink() {
                return Err(INVALID);
            }
            if ft.is_dir() {
                pending.push((full_path, rel));
            } else if ft.is_file() {
                if rel.starts_with("masters/") {
                    let len = meta.len();
                    if len > MAX_MASTER_BYTES {
                        return Err(LIMIT);
                    }
                    total_master_bytes = total_master_bytes.checked_add(len).ok_or(LIMIT)?;
                    if total_master_bytes > MAX_TOTAL_EXACT_BYTES {
                        return Err(LIMIT);
                    }
                }
                actual.insert(rel);
            } else {
                return Err(INVALID);
            }
        }
    }
    Ok(actual)
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn serialize_records(
    manifest: &ParsedManifest,
    payload_dir: &str,
    source_path: &str,
) -> Result<Vec<u8>, i32> {
    let header_size = HEADER_PREFIX_SIZE
        .checked_add(payload_dir.len())
        .and_then(|n| n.checked_add(source_path.len()))
        .and_then(|n| n.checked_add(manifest.occt_version.len()))
        .ok_or(LIMIT)?;
    let header_size_u32 = u32::try_from(header_size).map_err(|_| LIMIT)?;

    let mut total_size = header_size;
    for rec in &manifest.masters {
        let rec_size = MEMBER_PREFIX_SIZE
            .checked_add(rec.member.len())
            .ok_or(LIMIT)?;
        if u32::try_from(rec_size).is_err() {
            return Err(LIMIT);
        }
        total_size = total_size.checked_add(rec_size).ok_or(LIMIT)?;
        if total_size > MAX_MEMBERS_BYTES {
            return Err(LIMIT);
        }
    }
    if total_size > MAX_MEMBERS_BYTES {
        return Err(LIMIT);
    }

    let mut out = Vec::with_capacity(total_size);
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, header_size_u32);
    // Token placeholder at TOKEN_OFFSET (patched under lock once token is assigned).
    put_u64(&mut out, 0);
    put_u32(&mut out, manifest.schema);
    put_u32(&mut out, manifest.bintools_format);
    put_u64(&mut out, manifest.masters.len() as u64);
    put_u64(&mut out, payload_dir.len() as u64);
    put_u64(&mut out, source_path.len() as u64);
    put_u64(&mut out, manifest.occt_version.len() as u64);
    out.extend_from_slice(payload_dir.as_bytes());
    out.extend_from_slice(source_path.as_bytes());
    out.extend_from_slice(manifest.occt_version.as_bytes());

    for rec in &manifest.masters {
        let rec_size = (MEMBER_PREFIX_SIZE + rec.member.len()) as u32;
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, rec_size);
        put_u32(&mut out, KIND_MASTER_MEMBER);
        put_u32(&mut out, 0);
        out.extend_from_slice(&rec.object_id);
        out.extend_from_slice(&rec.sha256);
        put_u64(&mut out, rec.member.len() as u64);
        out.extend_from_slice(rec.member.as_bytes());
    }
    Ok(out)
}

fn prepare_impl(
    source_raw: &str,
    document_core_raw: Option<&str>,
    current_bintools_format: u32,
) -> Result<u64, i32> {
    if current_bintools_format == 0 {
        return Err(INVALID);
    }
    let mut permit = InFlightPermit::acquire()?;

    let source_abs = std::path::absolute(Path::new(source_raw)).map_err(|_| INVALID)?;
    let source_str = source_abs.to_str().ok_or(INVALID)?.to_owned();
    let (_pinned_link, before) = open_and_stamp_path(&source_abs).map_err(|_| SOURCE_CHANGED)?;
    // Canonicalize so the helper reads the resolved target directly rather than
    // chasing a symlink that could be retargeted during extraction.
    let source_target = resolve_canonical_no_unc(&source_abs).map_err(|_| SOURCE_CHANGED)?;
    let (_pinned_target, before_target) =
        open_and_stamp_path(&source_target).map_err(|_| SOURCE_CHANGED)?;
    if before != before_target {
        return Err(SOURCE_CHANGED);
    }

    let doc_core = resolve_document_core(document_core_raw)?;
    let temp_dir = TempDirGuard::create()?;
    let payload_dir = temp_dir.path().join("payload");
    let payload_str = payload_dir.to_str().ok_or(TOOL_UNAVAILABLE)?.to_owned();

    let unpack_res = run_bounded_command(
        &doc_core,
        &[
            std::ffi::OsStr::new("unpack"),
            source_target.as_os_str(),
            payload_dir.as_os_str(),
        ],
        UNPACK_TIMEOUT,
        UNPACK_MAX_OUTPUT,
    )?;
    if !unpack_res.success {
        return Err(CORRUPT);
    }

    let manifest_bytes = read_manifest_bytes(&payload_dir.join("manifest.json"))?;
    let manifest = parse_manifest(&manifest_bytes, current_bintools_format)?;
    let actual_members = collect_actual_members(&payload_dir)?;
    if actual_members != manifest.expected_members {
        return Err(INVALID);
    }

    let after_target = stamp_path(&source_target).map_err(|_| SOURCE_CHANGED)?;
    let after_link = stamp_path(&source_abs).map_err(|_| SOURCE_CHANGED)?;
    if after_target != before_target || after_link != before {
        return Err(SOURCE_CHANGED);
    }

    let mut serialized = serialize_records(&manifest, &payload_str, &source_str)?;

    let mut store = admissions()?;
    let mut token = store.next_token;
    while token == 0 || store.entries.contains_key(&token) {
        token = token.checked_add(1).ok_or(LIMIT)?;
    }
    let Some(token_slot) = serialized.get_mut(TOKEN_OFFSET..TOKEN_OFFSET + 8) else {
        return Err(INVALID);
    };
    token_slot.copy_from_slice(&token.to_le_bytes());

    store.next_token = token.checked_add(1).ok_or(LIMIT)?;
    permit.commit();
    store.in_flight = store.in_flight.saturating_sub(1);
    let data = Arc::new(AdmissionData {
        source_path: source_abs,
        stamp: before,
        serialized: Arc::from(serialized),
    });
    store.entries.insert(
        token,
        AdmissionEntry {
            data,
            temp_dir: Some(temp_dir),
            active_readers: 0,
            closing: false,
            releasing: false,
        },
    );
    Ok(token)
}

fn check_source_impl(token: u64) -> Result<(), i32> {
    let (_lease, data) = ReaderLease::acquire(token)?;
    let current = stamp_path(&data.source_path).map_err(|_| SOURCE_CHANGED)?;
    if current != data.stamp {
        return Err(SOURCE_CHANGED);
    }
    Ok(())
}

fn release_impl(token: u64) -> Result<(), i32> {
    if token == 0 {
        return Err(ABSENT);
    }
    let temp_dir = {
        let mut store = admissions()?;
        let entry = store.entries.get_mut(&token).ok_or(ABSENT)?;
        entry.closing = true;
        if entry.active_readers > 0 || entry.releasing {
            return Err(BUSY);
        }
        entry.releasing = true;
        entry.temp_dir.take()
    };

    let cleanup_res = match &temp_dir {
        Some(guard) => guard.cleanup(),
        None => Ok(()),
    };

    let mut store = admissions()?;
    match cleanup_res {
        Ok(()) => {
            if let Some(mut guard) = temp_dir {
                // Prevent Drop from running a redundant cleanup pass.
                guard.path = PathBuf::new();
            }
            store.entries.remove(&token);
            Ok(())
        }
        Err(_) => {
            if let Some(entry) = store.entries.get_mut(&token) {
                entry.temp_dir = temp_dir;
                entry.releasing = false;
            }
            Err(TOOL_UNAVAILABLE)
        }
    }
}

fn span_is_valid(pointer: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if pointer.is_null() {
        return false;
    }
    len <= isize::MAX as usize && (pointer as usize).checked_add(len).is_some()
}

fn ranges_overlap(first: usize, first_len: usize, second: usize, second_len: usize) -> bool {
    first_len != 0
        && second_len != 0
        && first < second.saturating_add(second_len)
        && second < first.saturating_add(first_len)
}

fn decode_utf8_no_nul(bytes: &[u8]) -> Result<String, i32> {
    if bytes.contains(&0) {
        return Err(INVALID);
    }
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| INVALID)
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_load_admission_abi() -> u32 {
    ABI_VERSION
}

/// Prepare a file-only native load admission: unpacks via `narwhal-document-core`,
/// validates canonical manifest schema/mappings and exact member set, and captures
/// source file identity. On success writes a nonzero token via `std::ptr::write`;
/// on any failure leaves `*token` untouched and removes any temporary files.
///
/// # Safety
/// `request` must point to one aligned, readable `LoadAdmissionPrepareV1` and
/// `token` to one aligned, writable `u64` that does not overlap `request` or any
/// input path span. `source_path` and `document_core_path` must be readable for
/// their declared lengths during this call. No caller pointers are retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_load_admission_prepare_v1(
    request: *const LoadAdmissionPrepareV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() {
        return INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<LoadAdmissionPrepareV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    let req_addr = request as usize;
    let tok_addr = token as usize;
    let req_size = std::mem::size_of::<LoadAdmissionPrepareV1>();
    let tok_size = std::mem::size_of::<u64>();
    if req_addr.checked_add(req_size).is_none() || tok_addr.checked_add(tok_size).is_none() {
        return INVALID;
    }
    if ranges_overlap(tok_addr, tok_size, req_addr, req_size) {
        return INVALID;
    }

    // Read version/size unaligned before trusting the full struct layout.
    // SAFETY: non-null and bounds-checked for at least 8 bytes above.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != PREPARE_SIZE {
        return INVALID;
    }

    // SAFETY: aligned, non-null, bounds-checked, and layout verified above.
    let req = unsafe { std::ptr::read(request) };
    if req.flags != 0 || req.current_bintools_format == 0 {
        return INVALID;
    }
    if req.source_path_len == 0 {
        return INVALID;
    }
    if req.source_path_len > MAX_PATH_BYTES as u64
        || req.document_core_path_len > MAX_PATH_BYTES as u64
    {
        return LIMIT;
    }
    let Ok(source_len) = usize::try_from(req.source_path_len) else {
        return LIMIT;
    };
    let Ok(doc_core_len) = usize::try_from(req.document_core_path_len) else {
        return LIMIT;
    };
    if !span_is_valid(req.source_path, source_len)
        || (doc_core_len > 0 && !span_is_valid(req.document_core_path, doc_core_len))
    {
        return INVALID;
    }
    if ranges_overlap(tok_addr, tok_size, req.source_path as usize, source_len)
        || (doc_core_len > 0
            && ranges_overlap(
                tok_addr,
                tok_size,
                req.document_core_path as usize,
                doc_core_len,
            ))
    {
        return INVALID;
    }

    // SAFETY: spans were checked for null, length, and address wrap above.
    let source_bytes = unsafe { std::slice::from_raw_parts(req.source_path, source_len) }.to_vec();
    let doc_core_bytes = if doc_core_len > 0 {
        // SAFETY: non-zero checked span above.
        Some(unsafe { std::slice::from_raw_parts(req.document_core_path, doc_core_len) }.to_vec())
    } else {
        None
    };

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<u64, i32> {
        let source_str = decode_utf8_no_nul(&source_bytes)?;
        let doc_core_str = match doc_core_bytes.as_deref() {
            Some(bytes) => Some(decode_utf8_no_nul(bytes)?),
            None => None,
        };
        prepare_impl(
            &source_str,
            doc_core_str.as_deref(),
            req.current_bintools_format,
        )
    }));
    match outcome {
        Ok(Ok(issued)) => {
            // SAFETY: aligned, non-null, non-overlapping u64 output; write without
            // forming `&mut u64` over potentially uninitialized caller memory.
            unsafe {
                std::ptr::write(token, issued);
            }
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Verify that the source file associated with `token` still matches the file
/// identity stamp observed during `prepare_v1`.
///
/// # Safety
/// Pure value argument; safe for any `u64` token. Unknown/closed tokens return
/// `ABSENT` (1); replaced/modified/missing source files return `SOURCE_CHANGED` (14).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_load_admission_check_source_v1(token: u64) -> i32 {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check_source_impl(token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Read the immutable serialized admission header and canonical master member
/// records for `token`. Returns the required byte length (`>= 0`), copying into
/// `output` ONLY when `required <= capacity`. Insufficient capacity (including
/// `NULL` with `capacity == 0`) leaves `output` byte-for-byte untouched.
/// Unknown or closing tokens return `-1` (`-(ABSENT)`).
///
/// # Safety
/// `output` must point to `capacity` writable bytes (or be `NULL` when
/// `capacity == 0`). No pointer is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_load_admission_members_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if capacity > isize::MAX as usize || (output.is_null() && capacity != 0) {
        return -(INVALID as i64);
    }
    if !output.is_null() && capacity > 0 && (output as usize).checked_add(capacity).is_none() {
        return -(INVALID as i64);
    }
    // Hold the ReaderLease across the copy so a concurrent release returns BUSY
    // rather than deleting the extraction directory before the copy completes.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<i64, i32> {
        let (_lease, data) = ReaderLease::acquire(token)?;
        let bytes = &data.serialized;
        if bytes.len() <= capacity && !bytes.is_empty() {
            // SAFETY: `capacity` checked non-null, non-wrapping, and `>= bytes.len()`.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
            }
        }
        Ok(bytes.len() as i64)
    }));
    match outcome {
        Ok(Ok(len)) => len,
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(PANIC as i64),
    }
}

/// Close and release `token`, removing its private extraction directory.
/// Rejects new `check_source_v1` / `members_v1` acquisitions immediately; if an
/// active reader lease is currently executing, returns `BUSY` (15) and retains
/// the entry until retried after the reader drains. Calling `release_v1` a second
/// time after `OK` returns `ABSENT` (1) and leaves no private files.
///
/// # Safety
/// Pure value argument; safe for any `u64` token.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_load_admission_release_v1(token: u64) -> i32 {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| release_impl(token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_while_reader_lease_active_returns_busy_and_drains_on_retry() {
        let guard = TempDirGuard::create().expect("temp dir");
        let payload_dir = guard.path().join("payload");
        fs::create_dir(&payload_dir).expect("payload dir");
        let source_path = guard.path().join("source.narwhal");
        fs::write(&source_path, b"fixture").expect("source fixture");
        let stamp = stamp_path(&source_path).expect("stamp");
        let token = {
            let mut store = admissions().expect("admissions");
            let mut t = store.next_token;
            while t == 0 || store.entries.contains_key(&t) {
                t += 1;
            }
            store.next_token = t + 1;
            store.entries.insert(
                t,
                AdmissionEntry {
                    data: Arc::new(AdmissionData {
                        source_path: source_path.clone(),
                        stamp,
                        serialized: Arc::from(vec![1u8, 2, 3, 4]),
                    }),
                    temp_dir: Some(guard),
                    active_readers: 0,
                    closing: false,
                    releasing: false,
                },
            );
            t
        };

        let (lease, _data) = ReaderLease::acquire(token).expect("acquire reader lease");
        // Closing rejects new readers and returns BUSY without freeing.
        assert_eq!(unsafe { narwhal_load_admission_release_v1(token) }, BUSY);
        assert!(payload_dir.is_dir(), "BUSY must retain private directory");
        assert_eq!(
            unsafe { narwhal_load_admission_check_source_v1(token) },
            ABSENT,
            "closing must reject new source checks"
        );
        assert_eq!(
            unsafe { narwhal_load_admission_members_v1(token, std::ptr::null_mut(), 0) },
            -(ABSENT as i64),
            "closing must reject new member reads"
        );

        drop(lease);
        // Retry after drain succeeds and deletes the private directory.
        assert_eq!(unsafe { narwhal_load_admission_release_v1(token) }, OK);
        assert!(
            !payload_dir.exists(),
            "release after drain must clean up private directory"
        );
        // Second release reports ABSENT and leaves no private files.
        assert_eq!(unsafe { narwhal_load_admission_release_v1(token) }, ABSENT);
        assert!(!payload_dir.exists());
    }

    #[test]
    fn occt_version_limit_counts_unicode_scalars_not_bytes() {
        // 65 'é' characters = 65 scalar chars (<= 128) but 130 UTF-8 bytes.
        let version = "é".repeat(65);
        assert_eq!(version.chars().count(), 65);
        assert_eq!(version.len(), 130);
        let manifest = serde_json::json!({
            "format": FORMAT_NAME,
            "schema": 1,
            "summary_codec": SUMMARY_CODEC,
            "document_member": DOCUMENT_MEMBER,
            "master_encoding": MASTER_ENCODING,
            "occt_version": version,
            "bintools_format": 4,
            "masters": [],
        });
        let bytes = serde_json::to_vec(&manifest).expect("serialize");
        let parsed = parse_manifest(&bytes, 4).expect("65-char UTF-8 occt_version accepted");
        assert_eq!(parsed.occt_version.chars().count(), 65);

        let too_long = "é".repeat(129);
        let manifest_long = serde_json::json!({
            "format": FORMAT_NAME,
            "schema": 1,
            "summary_codec": SUMMARY_CODEC,
            "document_member": DOCUMENT_MEMBER,
            "master_encoding": MASTER_ENCODING,
            "occt_version": too_long,
            "bintools_format": 4,
            "masters": [],
        });
        let bytes_long = serde_json::to_vec(&manifest_long).expect("serialize");
        assert_eq!(parse_manifest(&bytes_long, 4).err(), Some(INVALID));
    }
}
