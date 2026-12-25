// SPDX-License-Identifier: GPL-3.0-or-later
//! Bound a child process's memory wherever the gates run (Rust port of the shell/Python
//! launcher, same command line and the same rules).
//!
//! The cap is a systemd user scope (`systemd-run --user --scope -p MemoryMax=...`) when
//! one works. Without a systemd user session (containers, some CI runners) the child gets
//! an address-space limit (`RLIMIT_AS`) instead, applied by `narwhal-source-tools
//! memory-bound --rlimit` before it executes the command.
//!
//! `RLIMIT_AS` bounds VIRTUAL memory, and compilers reserve far more address space than
//! they touch (MEASURED: rustc fails to build `native/pure_core` under a 1 GiB
//! address-space limit while its peak resident set is 293 MB). OURS: the fallback allows
//! [`ADDRESS_SPACE_FACTOR`] times the `MemoryMax` value; it is a looser bound and the
//! notice says so. A child is never run unbounded. `NARWHAL_MEMORY_BOUND=systemd` or
//! `=rlimit` forces the choice.
//!
//! Command line: `memory-bound --max 1024M [--swap-max 0] [-p PROPERTY=VALUE]...
//! [--cwd DIR] -- command...`

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const MODE_ENV: &str = "NARWHAL_MEMORY_BOUND";
/// The address-space allowance in the fallback, as a multiple of `MemoryMax`.
pub const ADDRESS_SPACE_FACTOR: u64 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Systemd,
    Rlimit,
}

/// Bytes for a systemd size such as `1024M` or `3G` (powers of 1024).
pub fn size_bytes(text: &str) -> Result<u64, String> {
    let t = text.trim().to_ascii_uppercase();
    let (digits, unit) = match t.char_indices().last() {
        Some((i, c)) if "KMGT".contains(c) => (&t[..i], c),
        _ => (t.as_str(), ' '),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("not a memory size: {text:?}"));
    }
    let n: u64 = digits
        .parse()
        .map_err(|_| format!("not a memory size: {text:?}"))?;
    let scale: u64 = match unit {
        'K' => 1 << 10,
        'M' => 1 << 20,
        'G' => 1 << 30,
        'T' => 1 << 40,
        _ => 1,
    };
    n.checked_mul(scale)
        .ok_or_else(|| format!("not a memory size: {text:?}"))
}

/// The bound to use: forced by `forced` (the `NARWHAL_MEMORY_BOUND` value) or, when it is
/// empty, a systemd user scope when `scope_works()` says one works, else `RLIMIT_AS`.
pub fn mode_from(forced: &str, scope_works: impl FnOnce() -> bool) -> Result<Mode, String> {
    match forced.trim() {
        "systemd" => Ok(Mode::Systemd),
        "rlimit" => Ok(Mode::Rlimit),
        "" if scope_works() => Ok(Mode::Systemd),
        "" if cfg!(unix) => Ok(Mode::Rlimit),
        "" => Err("no memory bound available: no systemd user scope and no RLIMIT_AS".into()),
        other => Err(format!(
            "{MODE_ENV} must be one of systemd, rlimit, not {other:?}"
        )),
    }
}

fn user_scope_works() -> bool {
    Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "true"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The bound for this process's environment.
pub fn mode() -> Result<Mode, String> {
    mode_from(
        &std::env::var(MODE_ENV).unwrap_or_default(),
        user_scope_works,
    )
}

/// The one line that says which bound applies to a `memory_max` child.
pub fn describe(mode: Mode, memory_max: &str) -> Result<String, String> {
    Ok(match mode {
        Mode::Systemd => format!("memory bound: systemd user scope, MemoryMax={memory_max}"),
        Mode::Rlimit => {
            let limit = ADDRESS_SPACE_FACTOR * size_bytes(memory_max)?;
            format!(
                "memory bound: no systemd user session; RLIMIT_AS={}M ({ADDRESS_SPACE_FACTOR} x \
                 MemoryMax={memory_max}; address space, not resident memory; other scope \
                 properties are not enforced)",
                limit >> 20
            )
        }
    })
}

/// The argv prefix that runs a command under the bound. With a user scope this is exactly
/// `systemd-run --user --scope --quiet -p MemoryMax=... -p MemorySwapMax=...
/// [-p PROPERTY]... --`; otherwise `launcher memory-bound --rlimit --max ... [--cwd D] --`,
/// where `launcher` is the `narwhal-source-tools` executable. Of the properties only
/// `WorkingDirectory=` is honoured by the fallback.
pub fn prefix_for(
    mode: Mode,
    launcher: &Path,
    memory_max: &str,
    swap_max: &str,
    properties: &[String],
) -> Result<Vec<String>, String> {
    size_bytes(memory_max)?;
    let mut argv: Vec<String> = Vec::new();
    match mode {
        Mode::Systemd => {
            argv.extend(["systemd-run", "--user", "--scope", "--quiet"].map(String::from));
            argv.extend([
                "-p".into(),
                format!("MemoryMax={memory_max}"),
                "-p".into(),
                format!("MemorySwapMax={swap_max}"),
            ]);
            for p in properties {
                argv.extend(["-p".into(), p.clone()]);
            }
        }
        Mode::Rlimit => {
            argv.push(launcher.to_string_lossy().into_owned());
            argv.extend(["memory-bound", "--rlimit", "--max"].map(String::from));
            argv.push(memory_max.into());
            for p in properties {
                if let Some(dir) = p.strip_prefix("WorkingDirectory=") {
                    argv.extend(["--cwd".into(), dir.into()]);
                }
            }
        }
    }
    argv.push("--".into());
    Ok(argv)
}

/// [`prefix_for`] with this environment's mode and this executable as the launcher,
/// announcing the bound once to stderr.
pub fn prefix(memory_max: &str) -> Result<Vec<String>, String> {
    let mode = mode()?;
    eprintln!("{}", describe(mode, memory_max)?);
    let launcher: PathBuf = std::env::current_exe()
        .map_err(|e| format!("cannot locate the memory-bound launcher: {e}"))?;
    prefix_for(mode, &launcher, memory_max, "0", &[])
}

#[derive(Debug, PartialEq, Eq)]
pub struct Args {
    pub max: String,
    pub swap_max: String,
    pub properties: Vec<String>,
    pub cwd: Option<String>,
    pub rlimit: bool,
    pub command: Vec<String>,
}

pub fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = Args {
        max: String::new(),
        swap_max: "0".into(),
        properties: Vec::new(),
        cwd: None,
        rlimit: false,
        command: Vec::new(),
    };
    let mut i = 0;
    let value = |i: usize| {
        args.get(i + 1)
            .cloned()
            .ok_or_else(|| format!("{} needs a value", args[i]))
    };
    while i < args.len() {
        match args[i].as_str() {
            "--max" => out.max = value(i)?,
            "--swap-max" => out.swap_max = value(i)?,
            "-p" | "--property" => out.properties.push(value(i)?),
            "--cwd" => out.cwd = Some(value(i)?),
            "--rlimit" => {
                out.rlimit = true;
                i += 1;
                continue;
            }
            "--" => {
                out.command = args[i + 1..].to_vec();
                break;
            }
            other => return Err(format!("unknown memory-bound argument {other:?}")),
        }
        i += 2;
    }
    if out.max.is_empty() {
        return Err("--max is required".into());
    }
    size_bytes(&out.max)?;
    if out.command.is_empty() {
        return Err("no command after --".into());
    }
    Ok(out)
}

#[cfg(unix)]
fn exec_under_rlimit(memory_max: &str, cwd: Option<&str>, command: &[String]) -> String {
    use std::os::unix::process::CommandExt;
    #[repr(C)]
    struct Rlimit {
        cur: u64,
        max: u64,
    }
    unsafe extern "C" {
        fn getrlimit(resource: i32, rlim: *mut Rlimit) -> i32;
        fn setrlimit(resource: i32, rlim: *const Rlimit) -> i32;
    }
    const RLIMIT_AS: i32 = 9; // Linux
    const INFINITY: u64 = u64::MAX;
    let limit = match size_bytes(memory_max) {
        Ok(b) => ADDRESS_SPACE_FACTOR * b,
        Err(e) => return e,
    };
    let mut current = Rlimit { cur: 0, max: 0 };
    // SAFETY: plain libc calls on a stack struct of the kernel's layout.
    if unsafe { getrlimit(RLIMIT_AS, &mut current) } != 0 {
        return format!("getrlimit: {}", std::io::Error::last_os_error());
    }
    let soft = if current.max == INFINITY {
        limit
    } else {
        limit.min(current.max)
    };
    let hard = if current.max == INFINITY {
        soft
    } else {
        current.max
    };
    let wanted = Rlimit {
        cur: soft,
        max: hard,
    };
    // SAFETY: as above.
    if unsafe { setrlimit(RLIMIT_AS, &wanted) } != 0 {
        return format!("setrlimit: {}", std::io::Error::last_os_error());
    }
    let mut child = Command::new(&command[0]);
    child.args(&command[1..]);
    if let Some(dir) = cwd {
        child.current_dir(dir);
    }
    format!("cannot execute {:?}: {}", command[0], child.exec())
}

#[cfg(not(unix))]
fn exec_under_rlimit(_: &str, _: Option<&str>, _: &[String]) -> String {
    "RLIMIT_AS is unavailable on this platform".into()
}

/// `memory-bound` subcommand: execute the command under the bound; returns only on error.
pub fn cli(args: &[String]) -> i32 {
    let parsed = match parse(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("memory-bound: {e}");
            return 2;
        }
    };
    let mode = if parsed.rlimit {
        Mode::Rlimit
    } else {
        match mode() {
            Ok(m) => m,
            Err(e) => {
                eprintln!("memory-bound: {e}");
                return 2;
            }
        }
    };
    if !parsed.rlimit {
        match describe(mode, &parsed.max) {
            Ok(line) => eprintln!("{line}"),
            Err(e) => {
                eprintln!("memory-bound: {e}");
                return 2;
            }
        }
    }
    let err = match mode {
        Mode::Rlimit => exec_under_rlimit(&parsed.max, parsed.cwd.as_deref(), &parsed.command),
        Mode::Systemd => {
            let launcher = PathBuf::new();
            let head = match prefix_for(
                mode,
                &launcher,
                &parsed.max,
                &parsed.swap_max,
                &parsed.properties,
            ) {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("memory-bound: {e}");
                    return 2;
                }
            };
            let mut child = Command::new(&head[0]);
            child.args(&head[1..]).args(&parsed.command);
            if let Some(dir) = &parsed.cwd {
                child.current_dir(dir);
            }
            match child.status() {
                Ok(s) => return s.code().unwrap_or(1),
                Err(e) => format!("cannot execute systemd-run: {e}"),
            }
        }
    };
    eprintln!("memory-bound: {err}");
    127
}
