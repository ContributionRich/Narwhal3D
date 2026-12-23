//! Application-core source qualification and Linux development staging.
//!
//! Replaces `scripts/check_application_core.py`: owns source-inventory hashing,
//! target-directory containment checks, heavy-build locking, memory-reserve
//! admission, exact build/test/ABI step ordering, command-session probing, and
//! atomic development staging with backup verification.

use crate::{pure_gate, sha};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

pub const LIBRARY: &str = "libnarwhal_application_core.so";
pub const RUST_TOOLCHAIN: &str = "+1.95.0";
pub const MIN_MEM_AVAILABLE_KIB: u64 = 5 * 1024 * 1024;
pub const COMMAND_SESSION_EXPECTED: &str = "Location of point object:|2|1|(1.0, 2.0, 3.0)";
pub const QUALIFICATION_NOTE: &str =
    "host Linux development; not a portable release or other-OS acceptance";

const COMMAND_SESSION_PROBE: &str = concat!(
    "import sys,types\n",
    "sys.path.insert(0, sys.argv[1])\n",
    "from narwhal3d import native_command as n\n",
    "plane = types.SimpleNamespace(origin=(0.0, 0.0, 0.0), xaxis=(1.0, 0.0, 0.0),\n",
    "                              yaxis=(0.0, 1.0, 0.0), zaxis=(0.0, 0.0, 1.0))\n",
    "s = n.Session(n.COMMAND_POINT, 0, plane, 'Millimeters')\n",
    "r = s.feed(n.INPUT_TEXT, '1,2,3', 0, plane, 'Millimeters')\n",
    "s.close()\n",
    "print(s.first.prompt, r.transition, r.effect_kind, r.point, sep='|')\n",
);

const SOURCE_CRATES: [&str; 5] = [
    "native/application_core",
    "native/command_core",
    "native/document_mirror",
    "native/pure_core",
    "native/startup",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppGateReceipt {
    pub source_inputs: BTreeMap<String, String>,
    pub library_sha256: String,
    pub abi: u32,
    pub history_abi: u32,
    pub object_registry_abi: u32,
    pub load_jobs_abi: u32,
    pub save_jobs_abi: u32,
    pub qualification: String,
}

impl AppGateReceipt {
    pub fn to_json(&self) -> Value {
        json!({
            "source_inputs": self.source_inputs,
            "library_sha256": self.library_sha256,
            "abi": self.abi,
            "history_abi": self.history_abi,
            "object_registry_abi": self.object_registry_abi,
            "load_jobs_abi": self.load_jobs_abi,
            "save_jobs_abi": self.save_jobs_abi,
            "qualification": self.qualification,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppGateCli {
    pub root: PathBuf,
    pub target_dir: Option<PathBuf>,
    pub stage_dev: bool,
    pub print_default_target_dir: bool,
}

/// Host/process boundary for `app-gate`, allowing deterministic contract testing
/// without invoking real compilers, locks, or staging writes outside a sandbox.
pub trait GateOps {
    fn is_linux(&self) -> bool;
    fn mem_available_kib(&self) -> Result<u64, String>;
    fn memory_bound_prefix(&self, root: &Path, memory_max: &str) -> Result<Vec<String>, String>;
    fn acquire_heavy_lock(&mut self, lock_path: &Path) -> Result<(), String>;
    fn release_heavy_lock(&mut self);
    fn run_command(
        &mut self,
        command: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        timeout_secs: u64,
    ) -> Result<(), String>;
    fn probe_command_session(&mut self, library: &Path, root: &Path) -> Result<String, String>;
    fn atomic_replace(&mut self, source: &Path, destination: &Path) -> Result<(), String>;
}

pub fn lock_dir() -> PathBuf {
    let dir = env::var("NARWHAL_LOCK_DIR").unwrap_or_default();
    if dir.is_empty() {
        PathBuf::from("/tmp")
    } else {
        PathBuf::from(dir)
    }
}

pub fn heavy_lock_path() -> PathBuf {
    lock_dir().join("narwhal3d-heavy-build.lock")
}

pub fn default_target_dir() -> PathBuf {
    let xdg = env::var("XDG_CACHE_HOME").unwrap_or_default();
    if !xdg.is_empty() {
        return PathBuf::from(xdg).join("narwhal3d-application-core/target");
    }
    let home = env::var("HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| env::var("USERPROFILE").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| ".".to_string());
    PathBuf::from(home).join(".cache/narwhal3d-application-core/target")
}

pub fn digest_file(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    Ok(sha(&bytes))
}

pub fn parse_mem_available_kib(meminfo: &str) -> Result<u64, String> {
    for line in meminfo.lines() {
        if let Some(rest) = line.strip_prefix("MemAvailable:") {
            let token = rest
                .split_whitespace()
                .next()
                .ok_or_else(|| "malformed MemAvailable line in /proc/meminfo".to_string())?;
            return token
                .parse::<u64>()
                .map_err(|e| format!("invalid MemAvailable value {token:?}: {e}"));
        }
    }
    Err("MemAvailable not found in /proc/meminfo".to_string())
}

fn expand_tilde(path: &Path) -> PathBuf {
    if let Some(s) = path.to_str() {
        if s == "~" || s.starts_with("~/") || s.starts_with("~\\") {
            if let Some(home) = env::var("HOME")
                .ok()
                .filter(|v| !v.is_empty())
                .or_else(|| env::var("USERPROFILE").ok().filter(|v| !v.is_empty()))
            {
                let tail = s.strip_prefix('~').unwrap_or("");
                let tail = tail.trim_start_matches(['/', '\\']);
                return if tail.is_empty() {
                    PathBuf::from(home)
                } else {
                    PathBuf::from(home).join(tail)
                };
            }
        }
    }
    path.to_path_buf()
}

/// Resolve existing path ancestors (following symlinks) while preserving any
/// not-yet-created suffix components so containment checks catch symlinks even
/// when the final directory does not yet exist.
pub fn resolve_path(path: &Path) -> Result<PathBuf, String> {
    let expanded = expand_tilde(path);
    let absolute = if expanded.is_absolute() {
        expanded
    } else {
        env::current_dir()
            .map_err(|e| format!("cannot determine current directory: {e}"))?
            .join(expanded)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let mut suffix = Vec::new();
    let mut probe = normalized.as_path();
    loop {
        if probe.exists() {
            let mut canonical = fs::canonicalize(probe)
                .map_err(|e| format!("cannot resolve {}: {e}", probe.display()))?;
            for part in suffix.into_iter().rev() {
                canonical.push(part);
            }
            return Ok(canonical);
        }
        match (probe.parent(), probe.file_name()) {
            (Some(parent), Some(name)) => {
                suffix.push(name.to_os_string());
                probe = parent;
            }
            _ => return Ok(normalized),
        }
    }
}

pub fn validate_target_dir(root: &Path, target: &Path) -> Result<PathBuf, String> {
    let canonical_root = resolve_path(root)?;
    let resolved_target = resolve_path(target)?;
    if resolved_target == canonical_root || resolved_target.starts_with(&canonical_root) {
        return Err("application-core target must be outside the source checkout".to_string());
    }
    Ok(resolved_target)
}

pub fn source_inventory(root: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    for rel_crate in SOURCE_CRATES {
        let crate_dir = root.join(rel_crate);
        if !crate_dir.exists() {
            continue;
        }
        walk_crate(root, &crate_dir, &crate_dir, &mut files)?;
    }
    Ok(files)
}

fn walk_crate(
    root: &Path,
    crate_dir: &Path,
    current: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in
        fs::read_dir(current).map_err(|e| format!("cannot read {}: {e}", current.display()))?
    {
        let entry = entry.map_err(|e| format!("cannot read dir entry: {e}"))?;
        entries.push(entry.path());
    }
    entries.sort();
    for path in entries {
        let rel_to_crate = path
            .strip_prefix(crate_dir)
            .map_err(|e| format!("strip_prefix failed for {}: {e}", path.display()))?;
        if rel_to_crate.components().any(|c| c.as_os_str() == "target") {
            continue;
        }
        if path.is_dir() {
            walk_crate(root, crate_dir, &path, out)?;
        } else if path.is_file() {
            let rel_to_root = path
                .strip_prefix(root)
                .map_err(|e| format!("strip_prefix root failed for {}: {e}", path.display()))?;
            let key = rel_to_root.to_string_lossy().replace('\\', "/");
            out.insert(key, digest_file(&path)?);
        }
    }
    Ok(())
}

fn inherited_env(overrides: &[(&str, String)]) -> BTreeMap<String, String> {
    let mut map: BTreeMap<String, String> = env::vars().collect();
    for (k, v) in overrides {
        map.insert((*k).to_string(), v.clone());
    }
    map
}

pub fn build_with_ops(
    root: &Path,
    target: &Path,
    ops: &mut dyn GateOps,
) -> Result<(PathBuf, AppGateReceipt), String> {
    if !ops.is_linux() {
        return Err("use the platform native builder on Windows".to_string());
    }
    let resolved_target = validate_target_dir(root, target)?;
    let before = source_inventory(root)?;
    fs::create_dir_all(&resolved_target).map_err(|e| {
        format!(
            "cannot create target directory {}: {e}",
            resolved_target.display()
        )
    })?;

    let lock_path = heavy_lock_path();
    ops.acquire_heavy_lock(&lock_path)?;
    let build_result = (|| -> Result<(), String> {
        let available = ops.mem_available_kib()?;
        if available < MIN_MEM_AVAILABLE_KIB {
            return Err("need 4 GiB desktop reserve plus 1 GiB compiler allowance".to_string());
        }
        let build_env = inherited_env(&[
            ("CARGO_BUILD_JOBS", "1".to_string()),
            ("CARGO_INCREMENTAL", "0".to_string()),
        ]);
        let mut prefix = ops.memory_bound_prefix(root, "1024M")?;
        prefix.extend([
            "timeout".to_string(),
            "--kill-after=5s".to_string(),
            "180s".to_string(),
        ]);
        let manifest = root
            .join("native/application_core/Cargo.toml")
            .to_string_lossy()
            .into_owned();
        let target_str = resolved_target.to_string_lossy().into_owned();

        let fmt_cmd = [
            prefix.as_slice(),
            &[
                "cargo".to_string(),
                RUST_TOOLCHAIN.to_string(),
                "fmt".to_string(),
                "--manifest-path".to_string(),
                manifest.clone(),
                "--check".to_string(),
            ],
        ]
        .concat();
        ops.run_command(&fmt_cmd, root, &build_env, 180)?;

        let clippy_cmd = [
            prefix.as_slice(),
            &[
                "cargo".to_string(),
                RUST_TOOLCHAIN.to_string(),
                "clippy".to_string(),
                "--manifest-path".to_string(),
                manifest.clone(),
                "--locked".to_string(),
                "--offline".to_string(),
                "--all-targets".to_string(),
                "--target-dir".to_string(),
                target_str.clone(),
                "--".to_string(),
                "-D".to_string(),
                "warnings".to_string(),
            ],
        ]
        .concat();
        ops.run_command(&clippy_cmd, root, &build_env, 180)?;

        let test_cmd = [
            prefix.as_slice(),
            &[
                "cargo".to_string(),
                RUST_TOOLCHAIN.to_string(),
                "test".to_string(),
                "--manifest-path".to_string(),
                manifest.clone(),
                "--release".to_string(),
                "--locked".to_string(),
                "--offline".to_string(),
                "--target-dir".to_string(),
                target_str.clone(),
            ],
        ]
        .concat();
        ops.run_command(&test_cmd, root, &build_env, 180)?;

        let build_cmd = [
            prefix.as_slice(),
            &[
                "cargo".to_string(),
                RUST_TOOLCHAIN.to_string(),
                "build".to_string(),
                "--manifest-path".to_string(),
                manifest,
                "--release".to_string(),
                "--locked".to_string(),
                "--offline".to_string(),
                "--target-dir".to_string(),
                target_str,
            ],
        ]
        .concat();
        ops.run_command(&build_cmd, root, &build_env, 180)?;
        Ok(())
    })();
    ops.release_heavy_lock();
    build_result?;

    let library = resolved_target.join("release").join(LIBRARY);
    let library_str = library.to_string_lossy().into_owned();
    let python = pure_gate::python(root, "python3");
    let abi_env = inherited_env(&[
        ("NARWHAL_APPLICATION_CORE", library_str.clone()),
        ("NARWHAL_HISTORY_CORE", library_str.clone()),
        ("PYTHONDONTWRITEBYTECODE", "1".to_string()),
    ]);

    let abi_cmd = vec![
        python.clone(),
        "-B".to_string(),
        root.join("spike/test_document_session_abi.py")
            .to_string_lossy()
            .into_owned(),
        "--mutation".to_string(),
    ];
    ops.run_command(&abi_cmd, root, &abi_env, 180)?;

    let history_cmd = vec![
        python.clone(),
        "-B".to_string(),
        root.join("spike/test_rust_history_abi.py")
            .to_string_lossy()
            .into_owned(),
        "--mutations".to_string(),
    ];
    ops.run_command(&history_cmd, root, &abi_env, 180)?;

    let io_jobs_cmd = vec![
        python.clone(),
        "-B".to_string(),
        root.join("spike/test_native_load_jobs.py")
            .to_string_lossy()
            .into_owned(),
    ];
    ops.run_command(&io_jobs_cmd, root, &abi_env, 180)?;

    let registry_cmd = vec![
        python,
        "-B".to_string(),
        root.join("spike/test_document_registry_abi.py")
            .to_string_lossy()
            .into_owned(),
        "--library".to_string(),
        library_str,
        "--mutations".to_string(),
    ];
    ops.run_command(&registry_cmd, root, &abi_env, 180)?;

    let after = source_inventory(root)?;
    if before != after {
        return Err("application-core sources changed during qualification".to_string());
    }

    let library_sha256 = digest_file(&library)?;
    let receipt = AppGateReceipt {
        source_inputs: before,
        library_sha256,
        abi: 1,
        history_abi: 1,
        object_registry_abi: 1,
        load_jobs_abi: 1,
        save_jobs_abi: 2,
        qualification: QUALIFICATION_NOTE.to_string(),
    };
    Ok((library, receipt))
}

pub fn stage_with_ops(
    root: &Path,
    library: &Path,
    receipt: &AppGateReceipt,
    ops: &mut dyn GateOps,
) -> Result<PathBuf, String> {
    if receipt.abi != 1
        || receipt.history_abi != 1
        || receipt.object_registry_abi != 1
        || receipt.load_jobs_abi != 1
        || receipt.save_jobs_abi != 2
    {
        return Err(
            "metadata, history, object registry and I/O job ABIs must be qualified before staging"
                .to_string(),
        );
    }

    let destination = root
        .join("artifacts/application-core/linux-x86_64")
        .join(LIBRARY);
    let dest_parent = destination
        .parent()
        .ok_or_else(|| "staging destination has no parent directory".to_string())?;
    fs::create_dir_all(dest_parent).map_err(|e| {
        format!(
            "cannot create staging directory {}: {e}",
            dest_parent.display()
        )
    })?;

    if let Ok(meta) = fs::symlink_metadata(&destination) {
        if meta.file_type().is_symlink() {
            return Err("refusing symlink development artifact".to_string());
        }
        let existing_sha = digest_file(&destination)?;
        if existing_sha != receipt.library_sha256 {
            let backup = root
                .join("artifacts/application-core/backups")
                .join(&existing_sha)
                .join(LIBRARY);
            if let Some(backup_parent) = backup.parent() {
                fs::create_dir_all(backup_parent).map_err(|e| {
                    format!(
                        "cannot create backup directory {}: {e}",
                        backup_parent.display()
                    )
                })?;
            }
            if !backup.exists() {
                fs::copy(&destination, &backup)
                    .map_err(|e| format!("cannot copy backup {}: {e}", backup.display()))?;
            }
            let backup_sha = digest_file(&backup)?;
            if backup_sha != existing_sha {
                return Err("development artifact backup mismatch".to_string());
            }
        }
    }

    if receipt.source_inputs != source_inventory(root)?
        || digest_file(library)? != receipt.library_sha256
    {
        return Err("qualified inputs changed before development staging".to_string());
    }

    // The production Point command runs through this library's nc_* exports: drive a
    // real session before staging it (an incompatible artifact must not be staged).
    let probe_out = ops.probe_command_session(library, root)?;
    if probe_out.trim() != COMMAND_SESSION_EXPECTED {
        return Err(format!("command-session admission differs: {probe_out:?}"));
    }

    static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);
    let temp_name = format!(
        ".{LIBRARY}.tmp.{}.{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let temporary = dest_parent.join(temp_name);
    fs::copy(library, &temporary).map_err(|e| {
        let _ = fs::remove_file(&temporary);
        format!(
            "cannot stage temporary artifact {}: {e}",
            temporary.display()
        )
    })?;
    if let Err(err) = ops.atomic_replace(&temporary, &destination) {
        let _ = fs::remove_file(&temporary);
        return Err(err);
    }

    let receipt_json = serde_json::to_string_pretty(&receipt.to_json())
        .map_err(|e| format!("cannot serialize receipt: {e}"))?;
    fs::write(dest_parent.join("build.json"), format!("{receipt_json}\n"))
        .map_err(|e| format!("cannot write build.json: {e}"))?;

    println!(
        "Staged development application core: {}",
        destination.display()
    );
    Ok(destination)
}

pub fn run_gate_with_ops(
    root: &Path,
    target: &Path,
    stage_dev: bool,
    ops: &mut dyn GateOps,
) -> Result<(PathBuf, AppGateReceipt), String> {
    let (library, receipt) = build_with_ops(root, target, ops)?;
    if stage_dev {
        stage_with_ops(root, &library, &receipt, ops)?;
    }
    println!(
        "APPLICATION CORE GATE PASSED {} {}",
        library.display(),
        receipt.library_sha256
    );
    Ok((library, receipt))
}

pub fn parse_args(args: &[String], default_root: PathBuf) -> Result<AppGateCli, String> {
    let mut root = default_root;
    let mut target_dir = None;
    let mut stage_dev = false;
    let mut print_default_target_dir = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--target-dir" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "--target-dir argument missing".to_string())?;
                target_dir = Some(PathBuf::from(value));
            }
            "--stage-dev" => stage_dev = true,
            "--root" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "--root argument missing".to_string())?;
                root = PathBuf::from(value);
            }
            "--print-default-target-dir" => print_default_target_dir = true,
            other => return Err(format!("unknown application-core gate argument: {other}")),
        }
        i += 1;
    }
    Ok(AppGateCli {
        root,
        target_dir,
        stage_dev,
        print_default_target_dir,
    })
}

pub fn run_cli(args: &[String]) -> Result<(), String> {
    let cli = parse_args(args, pure_gate::project_root())?;
    if cli.print_default_target_dir {
        println!("{}", default_target_dir().display());
        return Ok(());
    }
    let target = cli.target_dir.unwrap_or_else(default_target_dir);
    let mut ops = RealGateOps::default();
    run_gate_with_ops(&cli.root, &target, cli.stage_dev, &mut ops)?;
    Ok(())
}

#[derive(Default)]
pub struct RealGateOps {
    #[cfg(target_os = "linux")]
    lock_file: Option<fs::File>,
}

impl GateOps for RealGateOps {
    fn is_linux(&self) -> bool {
        cfg!(target_os = "linux")
    }

    fn mem_available_kib(&self) -> Result<u64, String> {
        narwhal_platform_host::available_memory()
            .map(|bytes| bytes / 1024)
            .map_err(|e| format!("cannot read available memory: {e}"))
    }

    fn memory_bound_prefix(&self, root: &Path, memory_max: &str) -> Result<Vec<String>, String> {
        let forced = env::var("NARWHAL_MEMORY_BOUND").unwrap_or_default();
        let forced = forced.trim();
        let use_systemd = match forced {
            "systemd" => true,
            "rlimit" => false,
            "" => Command::new("systemd-run")
                .args(["--user", "--scope", "--quiet", "true"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success()),
            other => {
                return Err(format!(
                    "NARWHAL_MEMORY_BOUND must be one of systemd, rlimit, not {other:?}"
                ));
            }
        };
        if use_systemd {
            Ok(vec![
                "systemd-run".to_string(),
                "--user".to_string(),
                "--scope".to_string(),
                "--quiet".to_string(),
                "-p".to_string(),
                format!("MemoryMax={memory_max}"),
                "-p".to_string(),
                "MemorySwapMax=0".to_string(),
                "--".to_string(),
            ])
        } else {
            let python = pure_gate::python(root, "python3");
            Ok(vec![
                python,
                "-I".to_string(),
                root.join("spike/memory_bound.py")
                    .to_string_lossy()
                    .into_owned(),
                "--max".to_string(),
                memory_max.to_string(),
                "--".to_string(),
            ])
        }
    }

    fn acquire_heavy_lock(&mut self, lock_path: &Path) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            use std::{
                os::unix::io::AsRawFd,
                thread,
                time::{Duration, Instant},
            };
            unsafe extern "C" {
                fn flock(fd: i32, operation: i32) -> i32;
            }
            const LOCK_EX: i32 = 2;
            const LOCK_NB: i32 = 4;

            if let Some(parent) = lock_path.parent() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!("cannot create lock directory {}: {e}", parent.display())
                })?;
            }
            let file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(lock_path)
                .map_err(|e| format!("cannot open lock {}: {e}", lock_path.display()))?;
            let deadline = Instant::now() + Duration::from_secs(120);
            loop {
                let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
                if rc == 0 {
                    self.lock_file = Some(file);
                    return Ok(());
                }
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    if Instant::now() >= deadline {
                        return Err("application-core build slot unavailable".to_string());
                    }
                    thread::sleep(Duration::from_millis(250));
                    continue;
                }
                return Err(format!("flock failed on {}: {err}", lock_path.display()));
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = lock_path;
            Err("use the platform native builder on Windows".to_string())
        }
    }

    fn release_heavy_lock(&mut self) {
        #[cfg(target_os = "linux")]
        {
            self.lock_file = None;
        }
    }

    fn run_command(
        &mut self,
        command: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        timeout_secs: u64,
    ) -> Result<(), String> {
        println!("==> {}", command.join(" "));
        let (code, out, err) = pure_gate::execute(command, cwd, Some(env), None, timeout_secs)?;
        if !out.is_empty() {
            print!("{out}");
        }
        if !err.is_empty() {
            eprint!("{err}");
        }
        if code != 0 {
            return Err(format!(
                "command exited with status {code}: {}",
                command.join(" ")
            ));
        }
        Ok(())
    }

    fn probe_command_session(&mut self, library: &Path, root: &Path) -> Result<String, String> {
        let python = pure_gate::python(root, "python3");
        let resolved_lib = resolve_path(library)?;
        let resolved_root = resolve_path(root)?;
        let env_map = inherited_env(&[(
            "NARWHAL_APPLICATION_CORE",
            resolved_lib.to_string_lossy().into_owned(),
        )]);
        let args = vec![
            python,
            "-I".to_string(),
            "-B".to_string(),
            "-c".to_string(),
            COMMAND_SESSION_PROBE.to_string(),
            resolved_root.to_string_lossy().into_owned(),
        ];
        let (code, out, err) = pure_gate::execute(&args, root, Some(&env_map), None, 60)
            .map_err(|e| format!("command-session admission failed: {e}"))?;
        if code != 0 {
            let detail = if err.trim().is_empty() {
                format!("exit status {code}")
            } else {
                err.trim().to_string()
            };
            return Err(format!("command-session admission failed: {detail}"));
        }
        Ok(out.trim().to_string())
    }

    fn atomic_replace(&mut self, source: &Path, destination: &Path) -> Result<(), String> {
        fs::rename(source, destination).map_err(|e| {
            format!(
                "cannot replace {} with {}: {e}",
                destination.display(),
                source.display()
            )
        })
    }
}
