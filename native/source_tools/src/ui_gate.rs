//! Source-pinned UI-core qualification gate (`source_tools ui-gate`).
//!
//! Replaces `scripts/check_ui_core.py`: owns Cargo orchestration, filesystem provenance,
//! source receipts (`ui-core-source.json`); the isolated C-ABI probe is main's
//! `ui_core_probe` (reconciled with 7693ca1c).
//! Never installs or deploys.
use crate::{pure_gate, sha, ui_core_probe, windows_release};
use serde_json::{json, Value};
use std::{
    any::Any,
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub const UI_CORE_LIBRARY_LINUX: &str = "libnarwhal_ui_core.so";
pub const UI_CORE_SOURCE_RECEIPT: &str = "ui-core-source.json";
pub const DEFAULT_TARGET: &str = "/var/tmp/nwug/target";
pub const RUST_TOOLCHAIN: &str = "1.95.0";
pub const MIN_MEM_AVAILABLE_KB: u64 = 5 * 1024 * 1024;

/// The exports the gate requires. Reconciled with main's 7693ca1c: this is the single
/// packaging contract (`release_ui_core.json`, `windows_release::ui_core_exports`) that
/// the Linux and Windows release tooling and `ui_core_probe` also use, not a second list.
pub fn ui_core_exports() -> Vec<String> {
    windows_release::ui_core_exports()
}

/// The ui-core crate inputs the receipt must cover: main's packaging contract
/// (`release_ui_core.json` `required_source`), shared with the release tooling.
pub fn ui_core_required_source() -> Vec<String> {
    windows_release::ui_core_contract()["required_source"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

pub fn expected_identity() -> Value {
    Value::Object(windows_release::ui_core_identity())
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

pub fn ensure_regular_file(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|_| format!("missing regular ui-core file: {}", path.display()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(format!("missing regular ui-core file: {}", path.display()));
    }
    Ok(())
}

pub fn file_digest(path: &Path) -> Result<String, String> {
    ensure_regular_file(path)?;
    let bytes = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(sha(&bytes))
}

/// Complete SHA-256 inventory of `native/ui_core`, refusing missing required inputs
/// and any symlinked file or directory; ignores only `.git`, `target`, and `__pycache__`.
pub fn source_inventory(root: &Path) -> Result<BTreeMap<String, String>, String> {
    let native_dir = root.join("native");
    let crate_dir = native_dir.join("ui_core");
    for name in ui_core_required_source() {
        let p = crate_dir.join(&name);
        if !p.is_file() || is_symlink(&p) {
            return Err(format!(
                "missing ui-core source input: {}; source NOT qualified",
                p.display()
            ));
        }
    }
    for dir in [&native_dir, &crate_dir] {
        if is_symlink(dir) {
            return Err(format!("unreviewed source symlink: {}", dir.display()));
        }
    }
    let mut out = BTreeMap::new();
    walk_crate(&crate_dir, &crate_dir, &mut out)?;
    Ok(out)
}

fn walk_crate(
    crate_dir: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let mut entries = Vec::new();
    let rd = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("cannot read dir entry: {e}"))?;
        entries.push(entry);
    }
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
        if meta.file_type().is_dir()
            && matches!(name_str.as_ref(), ".git" | "target" | "__pycache__")
        {
            continue;
        }
        if meta.file_type().is_symlink() {
            return Err(format!("unreviewed source symlink: {}", path.display()));
        }
        if meta.file_type().is_dir() {
            walk_crate(crate_dir, &path, out)?;
        } else if meta.file_type().is_file() {
            let rel = path
                .strip_prefix(crate_dir)
                .map_err(|e| format!("path strip error: {e}"))?;
            let rel_posix = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            let key = format!("native/ui_core/{rel_posix}");
            let bytes =
                fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            out.insert(key, sha(&bytes));
        }
    }
    Ok(())
}

pub fn verify_receipt(dir: &Path, root: &Path, library_name: &str) -> Result<Value, String> {
    let receipt_path = dir.join(UI_CORE_SOURCE_RECEIPT);
    let binary_path = dir.join(library_name);
    ensure_regular_file(&receipt_path)?;
    ensure_regular_file(&binary_path)?;
    let raw = fs::read_to_string(&receipt_path)
        .map_err(|e| format!("cannot read source receipt: {e}"))?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|e| format!("malformed ui-core source receipt: {e}"))?;
    let obj = parsed
        .as_object()
        .ok_or_else(|| "ui-core source receipt must be a JSON object".to_string())?;
    if obj.len() != 2 || !obj.contains_key("inputs") || !obj.contains_key("sha256") {
        return Err("ui-core source receipt schema must have exact keys inputs and sha256".into());
    }
    let receipt_inputs = obj
        .get("inputs")
        .and_then(Value::as_object)
        .ok_or_else(|| "ui-core source receipt inputs must be an object".to_string())?;
    let receipt_sha = obj
        .get("sha256")
        .and_then(Value::as_str)
        .ok_or_else(|| "ui-core source receipt sha256 must be a string".to_string())?;
    let actual_inputs = source_inventory(root)?;
    if receipt_inputs.len() != actual_inputs.len()
        || actual_inputs
            .iter()
            .any(|(k, v)| receipt_inputs.get(k).and_then(Value::as_str) != Some(v.as_str()))
    {
        return Err("ui-core source receipt inputs do not match current source".into());
    }
    let actual_sha = file_digest(&binary_path)?;
    if receipt_sha != actual_sha {
        return Err("ui-core source receipt sha256 does not match library binary".into());
    }
    Ok(parsed)
}

pub fn check_unchanged(root: &Path, library: &Path, receipt: &Value) -> Result<(), String> {
    ensure_regular_file(library)?;
    let actual_inputs = source_inventory(root)?;
    let expected_inputs = json!(actual_inputs);
    if receipt.get("inputs") != Some(&expected_inputs) {
        return Err("ui-core sources changed during qualification".into());
    }
    let actual_sha = file_digest(library)?;
    if receipt.get("sha256").and_then(Value::as_str) != Some(actual_sha.as_str()) {
        return Err("ui-core binary changed during qualification".into());
    }
    Ok(())
}

pub fn check_memavailable_kb(meminfo: &str) -> Result<u64, String> {
    let available = meminfo
        .lines()
        .find_map(|row| {
            row.strip_prefix("MemAvailable:")
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|num| num.parse::<u64>().ok())
        })
        .ok_or_else(|| "cannot parse MemAvailable from /proc/meminfo".to_string())?;
    if available < MIN_MEM_AVAILABLE_KB {
        return Err("need 4 GiB desktop reserve + 1 GiB compiler allowance".into());
    }
    Ok(available)
}

pub fn heavy_build_lock_path(lock_dir: Option<&std::ffi::OsStr>) -> PathBuf {
    lock_dir
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("narwhal3d-heavy-build.lock")
}

pub trait GateHost {
    fn check_platform(&self) -> Result<(), String>;
    fn acquire_build_slot(&self) -> Result<Box<dyn Any>, String>;
    fn run_cargo(
        &self,
        step: &str,
        args: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<(), String>;
    fn probe_abi(&self, library: &Path) -> Result<Value, String>;
    fn atomic_replace(&self, from: &Path, to: &Path) -> Result<(), String> {
        fs::rename(from, to).map_err(|e| format!("atomic receipt replace failed: {e}"))
    }
}

pub struct SystemHost;

impl GateHost for SystemHost {
    fn check_platform(&self) -> Result<(), String> {
        if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            return Err(
                "host build requires Linux x86_64; use the platform release builder".into(),
            );
        }
        Ok(())
    }

    fn acquire_build_slot(&self) -> Result<Box<dyn Any>, String> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            use std::time::{Duration, Instant};
            unsafe extern "C" {
                fn flock(fd: i32, operation: i32) -> i32;
            }
            const LOCK_EX: i32 = 2;
            const LOCK_NB: i32 = 4;
            let lock_path = heavy_build_lock_path(std::env::var_os("NARWHAL_LOCK_DIR").as_deref());
            if let Some(parent) = lock_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&lock_path)
                .map_err(|e| {
                    format!("cannot open heavy-build lock {}: {e}", lock_path.display())
                })?;
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
                if rc == 0 {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err("ui-core heavy-build slot busy; nothing launched".into());
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            let meminfo = fs::read_to_string("/proc/meminfo")
                .map_err(|e| format!("cannot read /proc/meminfo: {e}"))?;
            check_memavailable_kb(&meminfo)?;
            Ok(Box::new(file))
        }
        #[cfg(not(unix))]
        {
            Err("host build slot requires Linux/POSIX flock".into())
        }
    }

    fn run_cargo(
        &self,
        step: &str,
        args: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        println!("==> {}", args.join(" "));
        let (code, out, err) = pure_gate::execute(args, cwd, Some(env), None, 190)?;
        if !out.is_empty() {
            print!("{out}");
        }
        if !err.is_empty() {
            eprint!("{err}");
        }
        if code != 0 {
            return Err(format!("ui-core cargo {step} failed with exit code {code}"));
        }
        Ok(())
    }

    fn probe_abi(&self, library: &Path) -> Result<Value, String> {
        ensure_regular_file(library)?;
        // main's executed probe (7693ca1c): isolated child, every packaging contract
        // executed, identity admitted against the same contract as the release tooling.
        ui_core_probe::probe_path(library, None)
    }
}

pub fn abi_probe(library: &Path, host: &dyn GateHost) -> Result<Value, String> {
    ensure_regular_file(library)?;
    let identity = host.probe_abi(library)?;
    if identity != expected_identity() {
        return Err(format!(
            "ui-core ABI/State88/transcript/export evidence differs: {identity}"
        ));
    }
    Ok(identity)
}

pub fn verify_library(root: &Path, library: &Path, host: &dyn GateHost) -> Result<Value, String> {
    source_inventory(root)?;
    let dir = library
        .parent()
        .ok_or_else(|| format!("invalid library path: {}", library.display()))?;
    let name = library
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| format!("invalid library file name: {}", library.display()))?;
    let receipt = verify_receipt(dir, root, name)?;
    let identity = abi_probe(library, host)?;
    check_unchanged(root, library, &receipt)?;
    if verify_receipt(dir, root, name)? != receipt {
        return Err("ui-core source receipt changed during qualification".into());
    }
    Ok(identity)
}

pub fn abi_only(library: &Path, host: &dyn GateHost) -> Result<Value, String> {
    let before = file_digest(library)?;
    let identity = abi_probe(library, host)?;
    if file_digest(library)? != before {
        return Err("ui-core binary changed during ABI probe".into());
    }
    Ok(identity)
}

fn make_temp_dir(parent: &Path, prefix: &str) -> Result<PathBuf, String> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    for _ in 0..64 {
        let id = SERIAL.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{prefix}{}-{id}", std::process::id()));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("cannot create temp dir: {e}")),
        }
    }
    Err("unable to allocate unique temporary directory".into())
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_receipt_atomic(path: &Path, receipt: &Value, host: &dyn GateHost) -> Result<(), String> {
    if is_symlink(path) {
        return Err(format!(
            "refusing symlink source receipt: {}",
            path.display()
        ));
    }
    let parent = path
        .parent()
        .ok_or_else(|| format!("invalid receipt path: {}", path.display()))?;
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let tmp = parent.join(format!(
        ".{}.tmp-{}-{}",
        UI_CORE_SOURCE_RECEIPT,
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let mut text = serde_json::to_string_pretty(receipt).map_err(|e| e.to_string())?;
    text.push('\n');
    let write_res = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()));
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("cannot write temporary receipt: {e}"));
    }
    let replace_res = host.atomic_replace(&tmp, path);
    if replace_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    replace_res
}

fn memory_bound_prefix(env: &BTreeMap<String, String>) -> Vec<String> {
    let mode = env
        .get("NARWHAL_MEMORY_BOUND")
        .map(String::as_str)
        .unwrap_or("auto");
    let use_systemd = match mode {
        "systemd" => true,
        "rlimit" | "none" => false,
        _ => {
            cfg!(target_os = "linux")
                && std::process::Command::new("systemd-run")
                    .args([
                        "--user",
                        "--scope",
                        "-p",
                        "MemoryMax=1G",
                        "-p",
                        "MemorySwapMax=0",
                        "true",
                    ])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
        }
    };
    if use_systemd {
        vec![
            "systemd-run".into(),
            "--user".into(),
            "--scope".into(),
            "-p".into(),
            "MemoryMax=1G".into(),
            "-p".into(),
            "MemorySwapMax=0".into(),
        ]
    } else {
        Vec::new()
    }
}

fn resolve_for_containment(path: &Path) -> PathBuf {
    if let Ok(c) = fs::canonicalize(path) {
        return c;
    }
    let mut tail = Vec::new();
    let mut cur = path.to_path_buf();
    while !cur.exists() {
        let Some(name) = cur.file_name() else {
            return path.to_path_buf();
        };
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            return path.to_path_buf();
        };
        cur = parent.to_path_buf();
    }
    let mut resolved = fs::canonicalize(&cur).unwrap_or(cur);
    for comp in tail.into_iter().rev() {
        resolved.push(comp);
    }
    resolved
}

pub fn build_gate(
    root: &Path,
    target: &Path,
    host: &dyn GateHost,
) -> Result<(PathBuf, Value), String> {
    host.check_platform()?;
    let root_canon = resolve_for_containment(root);
    let target_abs = if target.is_absolute() {
        target.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(target)
    };
    let target_cmp = resolve_for_containment(&target_abs);
    if target_cmp == root_canon
        || target_cmp.starts_with(&root_canon)
        || root_canon.starts_with(&target_cmp)
    {
        return Err("ui-core target must be outside, and not contain, the source checkout".into());
    }
    source_inventory(&root_canon)?;
    let _slot = host.acquire_build_slot()?;
    let before = source_inventory(&root_canon)?;
    fs::create_dir_all(&target_abs)
        .map_err(|e| format!("cannot create target dir {}: {e}", target_abs.display()))?;
    let release_dir = target_abs.join("release");
    let library = release_dir.join(UI_CORE_LIBRARY_LINUX);
    let receipt_path = release_dir.join(UI_CORE_SOURCE_RECEIPT);
    if is_symlink(&library) || is_symlink(&receipt_path) {
        return Err("refusing symlink ui-core build output".into());
    }
    if receipt_path.exists() {
        fs::remove_file(&receipt_path)
            .map_err(|e| format!("cannot invalidate old source receipt: {e}"))?;
    }
    let tmp_parent = target_abs.parent().unwrap_or(&target_abs);
    let tmp_guard = TempDirGuard(make_temp_dir(tmp_parent, "tmp-")?);
    let mut env: BTreeMap<String, String> = std::env::vars().collect();
    env.insert("CARGO_BUILD_JOBS".into(), "1".into());
    env.insert("CARGO_INCREMENTAL".into(), "0".into());
    env.insert(
        "CARGO_TARGET_DIR".into(),
        target_abs.to_string_lossy().into_owned(),
    );
    env.insert("TMPDIR".into(), tmp_guard.0.to_string_lossy().into_owned());
    env.remove("CARGO_BUILD_TARGET");

    let mut prefix = memory_bound_prefix(&env);
    prefix.extend([
        "timeout".into(),
        "--kill-after=5s".into(),
        "180s".into(),
        "cargo".into(),
        format!("+{RUST_TOOLCHAIN}"),
    ]);
    let manifest = root_canon
        .join("native/ui_core/Cargo.toml")
        .to_string_lossy()
        .into_owned();
    let target_str = target_abs.to_string_lossy().into_owned();
    let cargo_tail = [
        "--manifest-path".to_string(),
        manifest.clone(),
        "--locked".to_string(),
        "--offline".to_string(),
        "--target-dir".to_string(),
        target_str,
        "-j".to_string(),
        "1".to_string(),
    ];

    let mut fmt_cmd = prefix.clone();
    fmt_cmd.extend([
        "fmt".into(),
        "--manifest-path".into(),
        manifest,
        "--check".into(),
    ]);
    host.run_cargo("fmt", &fmt_cmd, &root_canon, &env)?;

    let mut clippy_cmd = prefix.clone();
    clippy_cmd.push("clippy".into());
    clippy_cmd.extend(cargo_tail.iter().cloned());
    clippy_cmd.extend([
        "--all-targets".into(),
        "--".into(),
        "-D".into(),
        "warnings".into(),
    ]);
    host.run_cargo("clippy", &clippy_cmd, &root_canon, &env)?;

    let mut test_cmd = prefix.clone();
    test_cmd.push("test".into());
    test_cmd.extend(cargo_tail.iter().cloned());
    test_cmd.push("--release".into());
    host.run_cargo("test", &test_cmd, &root_canon, &env)?;

    let mut build_cmd = prefix;
    build_cmd.push("build".into());
    build_cmd.extend(cargo_tail);
    build_cmd.push("--release".into());
    host.run_cargo("build", &build_cmd, &root_canon, &env)?;

    drop(tmp_guard);
    ensure_regular_file(&library)?;
    let receipt = json!({
        "inputs": before,
        "sha256": file_digest(&library)?,
    });
    let identity = abi_probe(&library, host)?;
    check_unchanged(&root_canon, &library, &receipt)?;
    write_receipt_atomic(&receipt_path, &receipt, host)?;
    Ok((library, identity))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliArgs {
    pub source_root: PathBuf,
    pub target_dir: Option<PathBuf>,
    pub library: Option<PathBuf>,
    pub abi_only: bool,
}

pub fn parse_args(args: &[String], default_root: PathBuf) -> Result<CliArgs, String> {
    let mut source_root = default_root;
    let mut target_dir: Option<PathBuf> = None;
    let mut library: Option<PathBuf> = None;
    let mut abi_only = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--source-root" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--source-root requires a value".to_string())?;
                source_root = PathBuf::from(v);
            }
            "--target-dir" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--target-dir requires a value".to_string())?;
                target_dir = Some(PathBuf::from(v));
            }
            "--library" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--library requires a value".to_string())?;
                library = Some(PathBuf::from(v));
            }
            "--abi-only" => abi_only = true,
            other => return Err(format!("unknown ui-gate argument: {other}")),
        }
        i += 1;
    }
    if abi_only && library.is_none() {
        return Err("--abi-only requires --library".into());
    }
    if library.is_some() && target_dir.is_some() {
        return Err("--target-dir is only for source builds".into());
    }
    Ok(CliArgs {
        source_root,
        target_dir,
        library,
        abi_only,
    })
}

pub fn run_cli_with_host(args: &[String], host: &dyn GateHost) -> Result<String, String> {
    let parsed = parse_args(args, pure_gate::project_root())?;
    let root = fs::canonicalize(&parsed.source_root).unwrap_or(parsed.source_root);
    let mut lines = Vec::new();
    let (label, library, identity) = if let Some(lib_arg) = parsed.library {
        // Keep absolute without resolving symlinks so symlink validation is never bypassed.
        let lib_path = if lib_arg.is_absolute() {
            lib_arg
        } else {
            std::env::current_dir()
                .map_err(|e| e.to_string())?
                .join(lib_arg)
        };
        if parsed.abi_only {
            let id = abi_only(&lib_path, host)?;
            (
                "UI CORE ABI ONLY PASSED; source NOT qualified",
                lib_path,
                id,
            )
        } else {
            let id = verify_library(&root, &lib_path, host)?;
            (
                "UI CORE SOURCE RECEIPT + ABI VERIFIED; build/tests not rerun",
                lib_path,
                id,
            )
        }
    } else {
        let target = parsed
            .target_dir
            .unwrap_or_else(|| PathBuf::from(DEFAULT_TARGET));
        let (lib_path, id) = build_gate(&root, &target, host)?;
        (
            "UI CORE SOURCE GATE PASSED (host development only)",
            lib_path,
            id,
        )
    };
    let id_json = serde_json::to_string(&identity).map_err(|e| e.to_string())?;
    lines.push(format!("{label} {} {id_json}", library.display()));
    if !parsed.abi_only {
        if let Some(parent) = library.parent() {
            lines.push(format!(
                "Source manifest: {}",
                parent.join(UI_CORE_SOURCE_RECEIPT).display()
            ));
        }
    }
    Ok(lines.join("\n"))
}

pub fn main(args: &[String]) -> i32 {
    match run_cli_with_host(args, &SystemHost) {
        Ok(out) => {
            println!("{out}");
            0
        }
        Err(e) => {
            eprintln!("UI CORE GATE FAILED: {e}");
            2
        }
    }
}
