//! Bounded-execution helpers shared by the observer gate: the argument parse outcome,
//! the heavy-build lock, the memory bound and the free-memory precheck.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseOutcome<T> {
    Help(String),
    Parsed(T),
}

pub fn default_lock_dir() -> PathBuf {
    env::var_os("NARWHAL_LOCK_DIR")
        .filter(|d| !d.is_empty())
        .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from)
}

pub fn heavy_lock_path(lock_dir: &Path) -> String {
    lock_dir
        .join("narwhal3d-heavy-build.lock")
        .to_string_lossy()
        .into_owned()
}

fn systemd_scope_available() -> bool {
    Command::new("systemd-run")
        .args([
            "--user",
            "--scope",
            "--quiet",
            "-p",
            "MemoryMax=64M",
            "-p",
            "MemorySwapMax=0",
            "true",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub fn memory_prefix(root: &Path, memory_max: &str, mode_override: Option<&str>) -> Vec<String> {
    let mode = mode_override
        .map(str::to_string)
        .or_else(|| env::var("NARWHAL_MEMORY_BOUND").ok());
    let use_systemd = match mode.as_deref() {
        Some("systemd") => true,
        Some("rlimit") => false,
        _ => systemd_scope_available(),
    };
    if use_systemd {
        vec![
            "systemd-run".into(),
            "--user".into(),
            "--scope".into(),
            "--quiet".into(),
            "-p".into(),
            format!("MemoryMax={memory_max}"),
            "-p".into(),
            "MemorySwapMax=0".into(),
        ]
    } else {
        vec![
            "python3".into(),
            "-I".into(),
            root.join("spike/memory_bound.py")
                .to_string_lossy()
                .into_owned(),
            "--max".into(),
            memory_max.into(),
            "--".into(),
        ]
    }
}

pub fn check_linux_mem_available() -> Result<(), String> {
    let meminfo = Path::new("/proc/meminfo");
    if !meminfo.is_file() {
        return Ok(());
    }
    let text = fs::read_to_string(meminfo)
        .map_err(|err| format!("failed to read /proc/meminfo: {err}"))?;
    let avail_kb = text
        .lines()
        .find_map(|line| {
            line.strip_prefix("MemAvailable:")
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|num| num.parse::<u64>().ok())
        })
        .ok_or_else(|| "MemAvailable not found in /proc/meminfo".to_string())?;
    if avail_kb < 5 * 1024 * 1024 {
        return Err("need 4 GiB desktop reserve plus compiler allowance".into());
    }
    Ok(())
}
