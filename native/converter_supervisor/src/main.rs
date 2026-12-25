use serde::Serialize;
use std::collections::VecDeque;
use std::io::{self, Read};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const MAX_CAPTURE_LIMIT: usize = 1024 * 1024;
const MIB: u64 = 1024 * 1024;
const MAX_MEMORY_MIB: u64 = 1024 * 1024;
/// A persistent (`--serve`) worker is recycled after this many requests by default.
const DEFAULT_MAX_REQUESTS: u64 = 64;

#[derive(Debug)]
struct Config {
    timeout: Duration,
    max_output: usize,
    memory_mib: Option<u64>,
    cancel_on_stdin_close: bool,
    serve: bool,
    max_requests: u64,
    environment: Vec<(String, String)>,
    program: String,
    arguments: Vec<String>,
}

#[derive(Serialize)]
struct Report {
    returncode: i32,
    stdout: String,
    stderr: String,
    timed_out: bool,
    error: Option<String>,
}

fn parse_memory_mib(value: &str) -> Result<u64, String> {
    let memory_mib = value
        .parse::<u64>()
        .map_err(|_| "--memory-mib must be an integer")?;
    if memory_mib == 0 || memory_mib > MAX_MEMORY_MIB {
        return Err(format!(
            "--memory-mib must be from 1 through {MAX_MEMORY_MIB}"
        ));
    }
    Ok(memory_mib)
}

fn parse_args_from(arguments: impl IntoIterator<Item = String>) -> Result<Config, String> {
    let mut args = arguments.into_iter();
    let mut timeout_ms = None;
    let mut max_output = 8192usize;
    let mut memory_mib = None;
    let mut cancel_on_stdin_close = false;
    let mut serve = false;
    let mut max_requests = DEFAULT_MAX_REQUESTS;
    let mut environment = Vec::new();
    let mut command = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--timeout-ms" => {
                timeout_ms = Some(
                    args.next()
                        .ok_or("--timeout-ms needs a value")?
                        .parse::<u64>()
                        .map_err(|_| "--timeout-ms must be an integer")?,
                );
            }
            "--max-output" => {
                max_output = args
                    .next()
                    .ok_or("--max-output needs a value")?
                    .parse::<usize>()
                    .map_err(|_| "--max-output must be an integer")?;
            }
            "--memory-mib" => {
                memory_mib = Some(parse_memory_mib(
                    &args.next().ok_or("--memory-mib needs a value")?,
                )?);
            }
            "--cancel-on-stdin-close" => cancel_on_stdin_close = true,
            "--serve" => serve = true,
            "--max-requests" => {
                max_requests = args
                    .next()
                    .ok_or("--max-requests needs a value")?
                    .parse::<u64>()
                    .map_err(|_| "--max-requests must be an integer")?;
                if max_requests == 0 {
                    return Err("--max-requests must be positive".to_owned());
                }
            }
            "--env" => {
                let item = args.next().ok_or("--env needs KEY=VALUE")?;
                let (key, value) = item.split_once('=').ok_or("--env needs KEY=VALUE")?;
                if key.is_empty() || key.contains('\0') || value.contains('\0') {
                    return Err("invalid environment entry".to_owned());
                }
                environment.push((key.to_owned(), value.to_owned()));
            }
            "--" => {
                command.extend(args);
                break;
            }
            _ => return Err(format!("unknown supervisor argument: {arg}")),
        }
    }
    if max_output == 0 || max_output > MAX_CAPTURE_LIMIT {
        return Err(format!(
            "--max-output must be from 1 through {MAX_CAPTURE_LIMIT}"
        ));
    }
    let timeout_ms = timeout_ms.ok_or("--timeout-ms is required")?;
    if timeout_ms == 0 {
        return Err("--timeout-ms must be positive".to_owned());
    }
    let program = command
        .first()
        .cloned()
        .ok_or("converter command is required")?;
    Ok(Config {
        timeout: Duration::from_millis(timeout_ms),
        max_output,
        memory_mib,
        cancel_on_stdin_close,
        serve,
        max_requests,
        environment,
        program,
        arguments: command.into_iter().skip(1).collect(),
    })
}

fn parse_args() -> Result<Config, String> {
    parse_args_from(std::env::args().skip(1))
}

fn memory_bytes(memory_mib: u64) -> u64 {
    memory_mib * MIB
}

fn read_tail(mut input: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut tail = VecDeque::with_capacity(limit);
    let mut chunk = [0u8; 8192];
    loop {
        let count = input.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        for byte in &chunk[..count] {
            if tail.len() == limit {
                tail.pop_front();
            }
            tail.push_back(*byte);
        }
    }
    Ok(tail.into_iter().collect())
}

/// macOS: no address-space limit here. MEASURED (Sonoma 14.8.9, x86_64): setrlimit(RLIMIT_AS)
/// fails with EINVAL in the child, so the worker never started ("could not start converter:
/// Invalid argument (os error 22)"). The guard's resident-size watchdog enforces the limit.
#[cfg(target_os = "macos")]
fn configure_command(command: &mut Command, _: Option<u64>) {
    use std::os::unix::process::CommandExt as _;
    // SAFETY: setpgid is async-signal-safe and touches no Rust-owned state in the child.
    unsafe {
        command.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn configure_command(command: &mut Command, memory_mib: Option<u64>) {
    use std::os::unix::process::CommandExt as _;
    let memory_bytes = memory_mib.map(memory_bytes);
    // SAFETY: setpgid and setrlimit are async-signal-safe and touch no Rust-owned state in the
    // child. All fallible parsing and arithmetic happened before spawning.
    unsafe {
        command.pre_exec(move || {
            if libc::setpgid(0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if let Some(memory_bytes) = memory_bytes {
                let memory_bytes = libc::rlim_t::try_from(memory_bytes).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "memory limit is too large")
                })?;
                let limit = libc::rlimit {
                    rlim_cur: memory_bytes,
                    rlim_max: memory_bytes,
                };
                if libc::setrlimit(libc::RLIMIT_AS, &limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

#[cfg(windows)]
fn configure_command(command: &mut Command, _: Option<u64>) {
    use std::os::windows::process::CommandExt as _;
    use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_SUSPENDED};
    command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_SUSPENDED);
}

#[cfg(not(any(unix, windows)))]
fn configure_command(_: &mut Command, _: Option<u64>) {}

#[cfg(unix)]
struct PlatformGuard {
    group: i32,
    /// macOS: set on drop, so the memory watchdog stops before the PID can be reused.
    #[cfg(target_os = "macos")]
    watchdog_stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

#[cfg(unix)]
impl PlatformGuard {
    fn attach(child: &Child, memory_mib: Option<u64>) -> io::Result<Self> {
        let group = i32::try_from(child.id())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "child PID overflow"))?;
        // elsewhere the kernel enforces the limit (RLIMIT_AS in configure_command)
        #[cfg(not(target_os = "macos"))]
        let _ = memory_mib;
        Ok(Self {
            group,
            #[cfg(target_os = "macos")]
            watchdog_stop: memory_mib.map(|mib| memory_watchdog(group, memory_bytes(mib))),
        })
    }

    fn terminate(&self) {
        // SAFETY: a negative PID targets only the process group created above.
        unsafe {
            libc::kill(-self.group, libc::SIGKILL);
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for PlatformGuard {
    fn drop(&mut self) {
        if let Some(stop) = &self.watchdog_stop {
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// Whether a resident size breaks the limit (the watchdog's whole decision, testable anywhere).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn over_memory_limit(resident_bytes: u64, limit_bytes: u64) -> bool {
    resident_bytes > limit_bytes
}

/// macOS memory limit: every 10 ms read the worker's resident size (proc_pidinfo
/// PROC_PIDTASKINFO) and SIGKILL its process group once it is over the limit, so the owner
/// sees the same "terminated by signal 9" outcome as a kernel-enforced kill. Polled, so a
/// burst inside one interval can overshoot briefly; RLIMIT_AS is unavailable there (above).
#[cfg(target_os = "macos")]
fn memory_watchdog(group: i32, limit_bytes: u64) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let flag = std::sync::Arc::clone(&stop);
    thread::spawn(move || {
        let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
        while !flag.load(Ordering::SeqCst) {
            // SAFETY: proc_pidinfo writes at most `size` bytes into the zeroed structure.
            let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
            let read = unsafe {
                libc::proc_pidinfo(
                    group,
                    libc::PROC_PIDTASKINFO,
                    0,
                    (&mut info as *mut libc::proc_taskinfo).cast(),
                    size,
                )
            };
            if read != size {
                return; // the worker is gone
            }
            if over_memory_limit(info.pti_resident_size, limit_bytes) {
                // SAFETY: a negative PID targets only the worker's own process group.
                unsafe {
                    libc::kill(-group, libc::SIGKILL);
                }
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    });
    stop
}

#[cfg(windows)]
struct PlatformGuard {
    job: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl PlatformGuard {
    fn attach(child: &Child, memory_mib: Option<u64>) -> io::Result<Self> {
        use std::mem::{size_of, zeroed};
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_JOB_MEMORY,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
        };
        let process_memory_limit = memory_mib
            .map(|memory_mib| {
                usize::try_from(memory_bytes(memory_mib)).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "memory limit is too large")
                })
            })
            .transpose()?;
        // SAFETY: handles are checked and the information size matches its C structure.
        unsafe {
            let job = windows_sys::Win32::System::JobObjects::CreateJobObjectW(
                std::ptr::null(),
                std::ptr::null(),
            );
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut information: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            information.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if let Some(process_memory_limit) = process_memory_limit {
                information.BasicLimitInformation.LimitFlags |=
                    JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_JOB_MEMORY;
                information.ProcessMemoryLimit = process_memory_limit;
                information.JobMemoryLimit = process_memory_limit;
            }
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &information as *const _ as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == FALSE
                || AssignProcessToJobObject(job, child.as_raw_handle() as _) == FALSE
            {
                let error = io::Error::last_os_error();
                CloseHandle(job);
                return Err(error);
            }
            #[link(name = "ntdll")]
            extern "system" {
                fn NtResumeProcess(process: windows_sys::Win32::Foundation::HANDLE) -> i32;
            }
            if NtResumeProcess(child.as_raw_handle() as _) != 0 {
                let error = io::Error::last_os_error();
                CloseHandle(job);
                return Err(error);
            }
            Ok(Self { job })
        }
    }

    fn terminate(&self) {
        // SAFETY: this process owns the job handle until Drop.
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for PlatformGuard {
    fn drop(&mut self) {
        // SAFETY: the handle is valid and closed exactly once.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.job);
        }
    }
}

#[cfg(not(any(unix, windows)))]
struct PlatformGuard;

#[cfg(not(any(unix, windows)))]
impl PlatformGuard {
    fn attach(_: &Child, _: Option<u64>) -> io::Result<Self> {
        Ok(Self)
    }
    fn terminate(&self) {}
}

fn lossy_tail(bytes: &[u8], limit: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    if text.len() <= limit {
        return text.into_owned();
    }
    let mut start = text.len() - limit;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

fn worker_command(config: &Config) -> Result<Command, String> {
    let mut command = Command::new(&config.program);
    command.args(&config.arguments);
    Ok(command)
}

fn supervise(config: Config) -> Report {
    let mut command = match worker_command(&config) {
        Ok(command) => command,
        Err(error) => {
            return Report {
                returncode: -1,
                stdout: String::new(),
                stderr: String::new(),
                timed_out: false,
                error: Some(error),
            }
        }
    };
    command
        .env_clear()
        .envs(config.environment)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_command(&mut command, config.memory_mib);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return Report {
                returncode: -1,
                stdout: String::new(),
                stderr: String::new(),
                timed_out: false,
                error: Some(format!("could not start converter: {error}")),
            };
        }
    };
    let guard = match PlatformGuard::attach(&child, config.memory_mib) {
        Ok(guard) => guard,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Report {
                returncode: -1,
                stdout: String::new(),
                stderr: String::new(),
                timed_out: false,
                error: Some(format!("could not contain converter process: {error}")),
            };
        }
    };
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let output_limit = config.max_output;
    let stdout_thread = thread::spawn(move || read_tail(stdout, output_limit));
    let stderr_thread = thread::spawn(move || read_tail(stderr, output_limit));

    // The owning host keeps this pipe open. EOF (including host death), a byte,
    // or a read error all revoke the worker lease. Never kill an OCCT thread in-process.
    let cancellation = config.cancel_on_stdin_close.then(|| {
        let (send, receive) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let _ = io::stdin().read(&mut [0u8; 1]);
            let _ = send.send(());
        });
        receive
    });
    let started = Instant::now();
    let mut timed_out = false;
    let mut cancelled = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None)
                if cancellation
                    .as_ref()
                    .is_some_and(|rx| rx.try_recv().is_ok()) =>
            {
                cancelled = true;
                guard.terminate();
                let _ = child.kill();
                break child.wait();
            }
            Ok(None) if started.elapsed() < config.timeout => {
                thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                timed_out = true;
                guard.terminate();
                let _ = child.kill();
                break child.wait();
            }
            Err(error) => {
                guard.terminate();
                let _ = child.kill();
                let _ = child.wait();
                break Err(error);
            }
        }
    };
    // On ordinary exit, kill the group only if a descendant still holds a pipe. Avoid sending a
    // signal to an already-empty numeric PGID, which could theoretically be reused.
    if !timed_out {
        thread::sleep(Duration::from_millis(20));
        if !stdout_thread.is_finished() || !stderr_thread.is_finished() {
            guard.terminate();
        }
    }
    let stdout = stdout_thread
        .join()
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    let stderr = stderr_thread
        .join()
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    match status {
        Ok(status) => {
            #[cfg(unix)]
            let signal = std::os::unix::process::ExitStatusExt::signal(&status);
            #[cfg(not(unix))]
            let signal: Option<i32> = None;
            let (returncode, error) =
                exit_outcome(status.code(), signal, timed_out, cancelled, config.timeout);
            Report {
                returncode,
                stdout: lossy_tail(&stdout, config.max_output),
                stderr: lossy_tail(&stderr, config.max_output),
                timed_out,
                error,
            }
        }
        Err(error) => Report {
            returncode: -1,
            stdout: lossy_tail(&stdout, config.max_output),
            stderr: lossy_tail(&stderr, config.max_output),
            timed_out,
            error: Some(format!("converter wait failed: {error}")),
        },
    }
}

/// Return code and reason for a finished converter. MEASURED: a document validator killed
/// by SIGSEGV (an OCCT allocation failure under its memory limit) was reported as status 1
/// with no error and no output, so Save told the user "validation worker failed: " and
/// nothing else; a timed-out one was likewise reported without a reason. A signal death is
/// now `-signal` (the Python fallback's convention) with its name, and every timeout says so.
fn exit_outcome(
    code: Option<i32>,
    signal: Option<i32>,
    timed_out: bool,
    cancelled: bool,
    timeout: Duration,
) -> (i32, Option<String>) {
    let returncode = code.unwrap_or_else(|| signal.map_or(1, |number| -number));
    let error = if cancelled {
        Some("converter cancelled by owner".to_owned())
    } else if timed_out {
        Some(format!(
            "converter timed out after {} seconds",
            timeout.as_secs_f64()
        ))
    } else {
        signal.map(|number| {
            let name = match number {
                4 => " (SIGILL)",
                6 => " (SIGABRT)",
                7 => " (SIGBUS)",
                8 => " (SIGFPE)",
                9 => " (SIGKILL, possibly the system out-of-memory killer)",
                11 => " (SIGSEGV)",
                15 => " (SIGTERM)",
                _ => "",
            };
            format!("converter was terminated by signal {number}{name}")
        })
    };
    (returncode, error)
}

fn main() {
    let config = match parse_args() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("narwhal-converter-supervisor: {error}");
            std::process::exit(2);
        }
    };
    if config.serve {
        serve::run(config);
        return;
    }
    let report = supervise(config);
    match serde_json::to_string(&report) {
        Ok(json) => println!("{json}"),
        Err(error) => {
            eprintln!("narwhal-converter-supervisor: could not encode report: {error}");
            std::process::exit(3);
        }
    }
}

mod serve;

#[cfg(test)]
mod tests {
    use super::{
        exit_outcome, lossy_tail, parse_args_from, parse_memory_mib, read_tail, MAX_MEMORY_MIB,
    };
    use std::time::Duration;

    #[test]
    fn every_abnormal_exit_carries_a_reason() {
        let limit = Duration::from_secs(600);
        assert_eq!(exit_outcome(Some(0), None, false, false, limit), (0, None));
        assert_eq!(exit_outcome(Some(7), None, false, false, limit), (7, None));
        let (code, error) = exit_outcome(None, Some(11), false, false, limit);
        assert_eq!(code, -11);
        assert_eq!(
            error.as_deref(),
            Some("converter was terminated by signal 11 (SIGSEGV)")
        );
        let (code, error) = exit_outcome(None, Some(9), true, false, limit);
        assert_eq!(code, -9);
        assert_eq!(
            error.as_deref(),
            Some("converter timed out after 600 seconds")
        );
        let (_, error) = exit_outcome(None, Some(9), false, true, limit);
        assert_eq!(error.as_deref(), Some("converter cancelled by owner"));
        assert_eq!(exit_outcome(None, None, false, false, limit), (1, None));
    }

    #[test]
    fn memory_watchdog_kills_only_above_the_limit() {
        assert!(!super::over_memory_limit(
            512 * super::MIB,
            512 * super::MIB
        ));
        assert!(super::over_memory_limit(
            512 * super::MIB + 1,
            512 * super::MIB
        ));
        assert!(!super::over_memory_limit(0, 1));
    }

    #[test]
    fn tail_keeps_only_the_latest_bytes() {
        assert_eq!(read_tail(&b"0123456789"[..], 4).unwrap(), b"6789");
    }

    #[test]
    fn lossy_utf8_tail_stays_inside_the_byte_limit() {
        let text = lossy_tail(&[0xff, 0xff, b'o', b'k'], 4);
        assert!(text.ends_with("ok"));
        assert!(text.len() <= 4);
    }

    #[test]
    fn memory_parser_accepts_only_positive_bounded_mib() {
        assert_eq!(parse_memory_mib("768").unwrap(), 768);
        assert!(parse_memory_mib("0").is_err());
        assert!(parse_memory_mib("-1").is_err());
        assert!(parse_memory_mib(&(MAX_MEMORY_MIB + 1).to_string()).is_err());
        assert!(parse_memory_mib("many").is_err());
    }

    #[test]
    fn cancellation_is_opt_in() {
        let args = [
            "--timeout-ms",
            "1000",
            "--cancel-on-stdin-close",
            "--",
            "worker",
        ];
        assert!(
            parse_args_from(args.map(str::to_owned))
                .unwrap()
                .cancel_on_stdin_close
        );
        let args = ["--timeout-ms", "1000", "--", "worker"];
        assert!(
            !parse_args_from(args.map(str::to_owned))
                .unwrap()
                .cancel_on_stdin_close
        );
    }

    #[test]
    fn argument_parser_carries_the_optional_memory_limit() {
        let arguments = [
            "--timeout-ms",
            "1000",
            "--memory-mib",
            "512",
            "--",
            "converter",
            "input.cdr",
        ]
        .map(str::to_owned);
        let config = parse_args_from(arguments).unwrap();
        assert_eq!(config.memory_mib, Some(512));
        assert_eq!(config.program, "converter");
        assert_eq!(config.arguments, ["input.cdr"]);
    }
}
