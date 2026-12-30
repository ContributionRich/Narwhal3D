// SPDX-License-Identifier: GPL-3.0-or-later
//! OURS: the trusted stdio MCP launcher (`narwhal-automation --mcp-launch`), the Rust
//! replacement for the deleted Python launcher. It starts ONE new,
//! visible native host (`narwhal-host`, no Blender, no Python bootstrap) over an
//! inherited AF_UNIX socket, waits for `narwhal-automation-ready-v1 <nonce>`, then
//! starts the Rust MCP server on that socket with the client's stdout. The protocol
//! and tool list are the server's and are unchanged.
//!
//! Behaviour follows the Python launcher (MEASURED, the deleted Python launcher's `main` /
//! `supervise` / `PrivateConfig`): the same consent text, options, static error
//! lines, 64 KiB boot-time input queue, EOF/lifetime handling, private
//! configuration retention, and owned-child reaping (the visible app is never
//! signalled). No incoming bytes choose an executable; the runtime is the fixed
//! packaged/staged location next to this binary.
//!
//! Windows: the native host refuses the inherited channel off Unix
//! (narwhal_host::automation `automation_platform_not_qualified`), so the launcher
//! says so by name instead of starting anything.

use narwhal_automation::mcp_launch_resolution::{self as res, RuntimePlan};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const CLI_FLAG: &str = "--mcp-launch";
pub const READY_PREFIX: &[u8] = b"narwhal-automation-ready-v1 ";
pub const MAX_PENDING: usize = 65_536;
pub const CONSENT: &str = "Read-only consent: this launches a NEW visible Narwhal app. Its initial \
document names, selection and metadata may be forwarded by your MCP client \
to an external model/provider. No modeling commands are authorized. \
Disconnecting or revoking MCP closes read access, not the visible app. \
Local work remains open; close the app yourself when finished. Its private \
temporary configuration is retained while the app may still be running.";

pub const ERR_TRANSPORT: &str = "launch/transport failed (details suppressed)";
pub const ERR_APP_EXITED: &str = "private application exited; read session closed";
pub const ERR_READY_TIMEOUT: &str =
    "application readiness timed out; check Main's bootstrap hook and UI readiness";
pub const ERR_QUEUE: &str = "client input exceeded bounded startup/relay queue";
pub const ERR_LIFETIME: &str = "invalid host lifetime signal";
pub const ERR_DISCONNECTED: &str = "application host disconnected before readiness";
pub const ERR_HANDSHAKE: &str = "invalid application readiness handshake";
pub const ERR_NOT_IN_RUNTIME: &str =
    "required bundled executable missing; ask Main to package the automation runtime";
pub const ERR_WINDOWS: &str =
    "native host automation on Windows is not implemented yet (no app was started)";
pub const MSG_SESSION_CLOSED: &str = "narwhal automation: read_session_closed_relaunch_session";

#[derive(Debug, PartialEq)]
pub struct Options {
    pub modeling: bool,
    pub startup_timeout: f64,
}

pub const USAGE: &str = "usage: narwhal-automation --mcp-launch (--read-only | --modeling) \
[--startup-timeout SECONDS]";

/// The Python launcher's argparse contract: exactly one of `--read-only` /
/// `--modeling`, optional `--startup-timeout` in 1..120 seconds (default 60).
pub fn parse_options(args: &[String]) -> Result<Options, String> {
    let (mut read_only, mut modeling, mut timeout) = (false, false, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f == "--startup-timeout" => (f, Some(v.to_string())),
            _ => (arg.as_str(), None),
        };
        match flag {
            "--read-only" => read_only = true,
            "--modeling" => modeling = true,
            "--startup-timeout" => {
                let value = match inline {
                    Some(v) => v,
                    None => it
                        .next()
                        .cloned()
                        .ok_or("argument --startup-timeout: expected one argument")?,
                };
                let parsed: f64 = value.parse().map_err(
                    |_| "argument --startup-timeout: startup timeout must be 1..120 seconds",
                )?;
                if !(1.0..=120.0).contains(&parsed) {
                    return Err(
                        "argument --startup-timeout: startup timeout must be 1..120 seconds".into(),
                    );
                }
                timeout = Some(parsed);
            }
            other => return Err(format!("unrecognized arguments: {other}")),
        }
    }
    if read_only && modeling {
        return Err("argument --modeling: not allowed with argument --read-only".into());
    }
    if !read_only && !modeling {
        return Err("one of the arguments --read-only --modeling is required".into());
    }
    Ok(Options {
        modeling,
        startup_timeout: timeout.unwrap_or(60.0),
    })
}

/// The runtime key for this build (`linux-x86_64`, `linux-arm64`, ...).
pub fn runtime_key() -> Result<String, &'static str> {
    let system = match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "macos",
        "windows" => "windows",
        _ => return Err(res::ERR_UNSUPPORTED_PLATFORM),
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "arm64",
        _ => return Err(res::ERR_UNSUPPORTED_PLATFORM),
    };
    Ok(format!("{system}-{arch}"))
}

/// The tree root this binary was staged into: `<root>/runtime/<key>/bin/` (packaged),
/// `<root>/artifacts/automation/<key>/` (development), or a macOS app bundle's
/// `<App>.app/Contents/` (the binary in `Contents/MacOS/`). Anything else is refused.
pub fn root_from_exe(exe: &Path, key: &str) -> Result<PathBuf, &'static str> {
    let dir = exe.parent().ok_or(ERR_NOT_IN_RUNTIME)?;
    let name = |p: &Path| p.file_name().and_then(|n| n.to_str()).map(str::to_owned);
    if key.starts_with("macos-") && name(dir).as_deref() == Some("MacOS") {
        let contents = dir.parent().ok_or(ERR_NOT_IN_RUNTIME)?;
        let bundle = contents.parent().ok_or(ERR_NOT_IN_RUNTIME)?;
        if name(contents).as_deref() == Some("Contents")
            && name(bundle).is_some_and(|n| n.ends_with(".app"))
        {
            return Ok(contents.to_path_buf());
        }
    }
    if name(dir).as_deref() == Some("bin") {
        let keyed = dir.parent().ok_or(ERR_NOT_IN_RUNTIME)?;
        let runtime = keyed.parent().ok_or(ERR_NOT_IN_RUNTIME)?;
        if name(keyed).as_deref() == Some(key) && name(runtime).as_deref() == Some("runtime") {
            return runtime
                .parent()
                .map(Path::to_path_buf)
                .ok_or(ERR_NOT_IN_RUNTIME);
        }
    }
    if name(dir).as_deref() == Some(key) {
        let automation = dir.parent().ok_or(ERR_NOT_IN_RUNTIME)?;
        let artifacts = automation.parent().ok_or(ERR_NOT_IN_RUNTIME)?;
        if name(automation).as_deref() == Some("automation")
            && name(artifacts).as_deref() == Some("artifacts")
        {
            return artifacts
                .parent()
                .map(Path::to_path_buf)
                .ok_or(ERR_NOT_IN_RUNTIME);
        }
    }
    Err(ERR_NOT_IN_RUNTIME)
}

/// `narwhal-automation --mcp-launch ...`: the launcher's `main`.
pub fn run_cli(args: &[String]) -> i32 {
    let options = match parse_options(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{USAGE}\nnarwhal-automation --mcp-launch: error: {e}");
            return 2;
        }
    };
    let result = (|| -> Result<i32, &'static str> {
        let key = runtime_key()?;
        if key.starts_with("windows-") {
            return Err(ERR_WINDOWS);
        }
        let exe = std::env::current_exe().map_err(|_| ERR_NOT_IN_RUNTIME)?;
        let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
        let root = root_from_exe(&exe, &key)?;
        let environ: BTreeMap<String, String> = std::env::vars().collect();
        let runtime = res::resolve_native_runtime(&root, &key, &environ)?;
        eprintln!("{CONSENT}");
        supervise_with_config(&runtime, &environ, &options)
    })();
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("narwhal automation: {e}");
            1
        }
    }
}

#[cfg(not(unix))]
fn supervise_with_config(
    _: &RuntimePlan,
    _: &BTreeMap<String, String>,
    _: &Options,
) -> Result<i32, &'static str> {
    Err(ERR_WINDOWS)
}

#[cfg(unix)]
fn supervise_with_config(
    runtime: &RuntimePlan,
    environ: &BTreeMap<String, String>,
    options: &Options,
) -> Result<i32, &'static str> {
    unix::with_private_config(|config| unix::supervise(runtime, config, environ, options))
}

#[cfg(unix)]
pub mod unix {
    use super::*;
    use narwhal_automation::mcp_private_lifecycle::{
        AppLifecycleState, apply_private_config_retention,
    };
    use narwhal_automation::windows_mcp_supervisor::{LogFilter, csprng_hex, reap_owned};
    use std::io::{ErrorKind, Read, Write};
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, ChildStderr, ChildStdin, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    static CANCELLED: AtomicBool = AtomicBool::new(false);

    extern "C" fn cancel(_: libc::c_int) {
        CANCELLED.store(true, Ordering::SeqCst);
    }

    /// The Python `PrivateConfig`: a fresh `narwhal-mcp-*` temporary folder,
    /// retained while the app may still run (Rust retention policy).
    pub struct PrivateConfig {
        pub path: PathBuf,
        pub app: Option<Child>,
        pub launch_attempted: bool,
    }

    fn mkdtemp() -> Result<PathBuf, &'static str> {
        use std::ffi::{CString, OsString};
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let template = std::env::temp_dir().join("narwhal-mcp-XXXXXX");
        let mut raw = CString::new(template.as_os_str().as_bytes())
            .map_err(|_| ERR_TRANSPORT)?
            .into_bytes_with_nul();
        // SAFETY: `raw` is a writable NUL-terminated template.
        let made = unsafe { libc::mkdtemp(raw.as_mut_ptr().cast()) };
        if made.is_null() {
            return Err(ERR_TRANSPORT);
        }
        raw.pop();
        Ok(PathBuf::from(OsString::from_vec(raw)))
    }

    pub fn with_private_config(
        body: impl FnOnce(&mut PrivateConfig) -> Result<i32, &'static str>,
    ) -> Result<i32, &'static str> {
        let mut config = PrivateConfig {
            path: mkdtemp()?,
            app: None,
            launch_attempted: false,
        };
        let result = body(&mut config);
        let state = match config.app.as_mut() {
            None => AppLifecycleState::Absent,
            Some(app) => match app.try_wait() {
                Ok(None) => AppLifecycleState::Running,
                _ => AppLifecycleState::Exited,
            },
        };
        let retained = apply_private_config_retention(&config.path, config.launch_attempted, state);
        match (result, retained) {
            (Err(e), _) => Err(e),
            (Ok(_), Err(e)) => Err(e),
            (Ok(code), Ok(_)) => Ok(code),
        }
    }

    fn set_nonblocking(fd: RawFd, on: bool) -> bool {
        // SAFETY: fcntl on a descriptor this process owns.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags < 0 {
                return false;
            }
            let was = flags & libc::O_NONBLOCK != 0;
            let new = if on {
                flags | libc::O_NONBLOCK
            } else {
                flags & !libc::O_NONBLOCK
            };
            libc::fcntl(fd, libc::F_SETFL, new);
            was
        }
    }

    /// Child setup: keep exactly `keep` (CLOEXEC cleared, same numbers), close every
    /// other inherited descriptor above stderr, start a new session.
    fn child_fds(cmd: &mut Command, keep: Vec<RawFd>) {
        // SAFETY: only async-signal-safe calls (fcntl, close, setsid) after fork.
        unsafe {
            cmd.pre_exec(move || {
                for fd in 3..1024 {
                    if keep.contains(&fd) {
                        libc::fcntl(fd, libc::F_SETFD, 0);
                    } else {
                        libc::close(fd);
                    }
                }
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    struct Guard {
        input_fd: RawFd,
        was_blocking: bool,
        old: Vec<(libc::c_int, libc::sighandler_t)>,
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            set_nonblocking(self.input_fd, !self.was_blocking);
            for (sig, handler) in &self.old {
                // SAFETY: restoring the handler saved below.
                unsafe { libc::signal(*sig, *handler) };
            }
        }
    }

    /// The Python `supervise` on Unix: byte relay and process lifecycle only.
    pub fn supervise(
        runtime: &RuntimePlan,
        config: &mut PrivateConfig,
        environ: &BTreeMap<String, String>,
        options: &Options,
    ) -> Result<i32, &'static str> {
        supervise_io(
            runtime,
            config,
            environ,
            options,
            libc::STDIN_FILENO,
            Stdio::inherit(),
        )
    }

    pub fn supervise_io(
        runtime: &RuntimePlan,
        config: &mut PrivateConfig,
        environ: &BTreeMap<String, String>,
        options: &Options,
        input_fd: RawFd,
        output: Stdio,
    ) -> Result<i32, &'static str> {
        CANCELLED.store(false, Ordering::SeqCst);
        let mut old = Vec::new();
        for sig in [libc::SIGINT, libc::SIGTERM] {
            // SAFETY: installing a handler that only stores an atomic flag.
            let prev = unsafe { libc::signal(sig, cancel as *const () as libc::sighandler_t) };
            old.push((sig, prev));
        }
        let was_nonblocking = set_nonblocking(input_fd, true);
        let _guard = Guard {
            input_fd,
            was_blocking: !was_nonblocking,
            old,
        };
        let mut children: Vec<Child> = Vec::new();
        let result = relay(
            runtime,
            config,
            environ,
            options,
            input_fd,
            output,
            &mut children,
        );
        // Only the owned server is reaped; the visible app is never signalled.
        let reaped = reap_owned(&mut children);
        match (result, reaped) {
            (Err(e), _) | (Ok(_), Err(e)) => Err(e),
            (Ok(code), Ok(())) => Ok(code),
        }
    }

    fn exit_code(status: std::process::ExitStatus) -> i32 {
        use std::os::unix::process::ExitStatusExt;
        // Python `raise SystemExit(returncode)`: a signal -N exits 256 - N.
        status
            .code()
            .unwrap_or_else(|| 256 - status.signal().unwrap_or(1))
    }

    fn relay(
        runtime: &RuntimePlan,
        config: &mut PrivateConfig,
        environ: &BTreeMap<String, String>,
        options: &Options,
        input_fd: RawFd,
        output: Stdio,
        children: &mut Vec<Child>,
    ) -> Result<i32, &'static str> {
        let nonce = csprng_hex(16)?;
        let (app_end, server_end) = UnixStream::pair().map_err(|_| ERR_TRANSPORT)?;
        server_end
            .set_nonblocking(true)
            .map_err(|_| ERR_TRANSPORT)?;
        let (life_parent, life_app) = UnixStream::pair().map_err(|_| ERR_TRANSPORT)?;
        life_parent
            .set_nonblocking(true)
            .map_err(|_| ERR_TRANSPORT)?;
        let mut env = res::native_application_environment(
            runtime,
            &config.path,
            i64::from(app_end.as_raw_fd()),
            &nonce,
            environ,
            options.modeling,
            ':',
        )?;
        env.push((
            "NARWHAL_AUTOMATION_LIFETIME_FD".into(),
            life_app.as_raw_fd().to_string(),
        ));
        let mut app_cmd = Command::new(&runtime.app);
        app_cmd
            .current_dir(&runtime.root)
            .env_clear()
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        child_fds(
            &mut app_cmd,
            vec![app_end.as_raw_fd(), life_app.as_raw_fd()],
        );
        config.launch_attempted = true;
        config.app = Some(app_cmd.spawn().map_err(|_| ERR_TRANSPORT)?);
        drop(life_app);
        drop(app_end);

        let mut expected = READY_PREFIX.to_vec();
        expected.extend_from_slice(nonce.as_bytes());
        expected.push(b'\n');
        let mut ready: Vec<u8> = Vec::new();
        let mut pending: Vec<u8> = Vec::new();
        let mut server_end = Some(server_end);
        let mut life_parent = Some(life_parent);
        let mut output = Some(output);
        let mut server_in: Option<ChildStdin> = None;
        let mut server_err: Option<ChildStderr> = None;
        let mut filter = LogFilter::new();
        let mut stderr = std::io::stderr();
        let deadline = Instant::now() + Duration::from_secs_f64(options.startup_timeout);
        let mut buf = vec![0u8; 4096];
        loop {
            if CANCELLED.load(Ordering::SeqCst) {
                return Ok(130);
            }
            let app = config.app.as_mut().ok_or(ERR_TRANSPORT)?;
            if app.try_wait().map_err(|_| ERR_TRANSPORT)?.is_some() {
                return Err(ERR_APP_EXITED);
            }
            if let Some(server) = children.first_mut() {
                if let Some(status) = server.try_wait().map_err(|_| ERR_TRANSPORT)? {
                    return Ok(exit_code(status));
                }
            } else if Instant::now() >= deadline {
                return Err(ERR_READY_TIMEOUT);
            }
            // Poll set: input, ready socket, lifetime socket, server stderr, server stdin.
            let mut fds: Vec<libc::pollfd> = Vec::with_capacity(5);
            let mut tags: Vec<u8> = Vec::with_capacity(5);
            let mut add = |fd: RawFd, events: libc::c_short, tag: u8| {
                fds.push(libc::pollfd {
                    fd,
                    events,
                    revents: 0,
                });
                tags.push(tag);
            };
            add(input_fd, libc::POLLIN, b'i');
            if let Some(s) = &server_end {
                add(s.as_raw_fd(), libc::POLLIN, b'r');
            }
            if let Some(l) = &life_parent {
                add(l.as_raw_fd(), libc::POLLIN, b'l');
            }
            if let Some(e) = &server_err {
                add(e.as_raw_fd(), libc::POLLIN, b'g');
            }
            if let (Some(w), false) = (&server_in, pending.is_empty()) {
                add(w.as_raw_fd(), libc::POLLOUT, b'w');
            }
            // SAFETY: `fds` is a valid array of `fds.len()` pollfd entries.
            let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 50) };
            if n < 0 {
                if std::io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                    continue;
                }
                return Err(ERR_TRANSPORT);
            }
            for (pfd, tag) in fds.iter().zip(&tags) {
                let ready_bits = libc::POLLIN | libc::POLLOUT | libc::POLLHUP | libc::POLLERR;
                if pfd.revents & ready_bits == 0 {
                    continue;
                }
                match tag {
                    b'i' => {
                        let want = 4096.min(MAX_PENDING + 1 - pending.len());
                        // SAFETY: reading into an owned buffer of at least `want` bytes.
                        let got = unsafe { libc::read(input_fd, buf.as_mut_ptr().cast(), want) };
                        if got < 0 {
                            let e = std::io::Error::last_os_error();
                            if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) {
                                continue;
                            }
                            return Err(ERR_TRANSPORT);
                        }
                        if got == 0 {
                            return Ok(0); // EOF also works during boot and a pending read.
                        }
                        pending.extend_from_slice(&buf[..got as usize]);
                        if pending.len() > MAX_PENDING {
                            return Err(ERR_QUEUE);
                        }
                    }
                    b'r' => {
                        let Some(sock) = server_end.as_mut() else {
                            continue;
                        };
                        let want = expected.len() + 1 - ready.len();
                        let got = match sock.read(&mut buf[..want]) {
                            Ok(n) => n,
                            Err(e) if e.kind() == ErrorKind::WouldBlock => continue,
                            Err(_) => return Err(ERR_TRANSPORT),
                        };
                        if got == 0 {
                            return Err(ERR_DISCONNECTED);
                        }
                        ready.extend_from_slice(&buf[..got]);
                        if !expected.starts_with(&ready) {
                            return Err(ERR_HANDSHAKE);
                        }
                        if ready == expected {
                            let sock = server_end.take().ok_or(ERR_TRANSPORT)?;
                            sock.set_nonblocking(false).map_err(|_| ERR_TRANSPORT)?;
                            let fd = sock.as_raw_fd();
                            let mut cmd = Command::new(&runtime.server);
                            cmd.current_dir(&runtime.root)
                                .env_clear()
                                .env("NARWHAL_AUTOMATION_FD", fd.to_string())
                                .env("NARWHAL_AUTOMATION_SESSION", &nonce)
                                .stdin(Stdio::piped())
                                .stdout(output.take().ok_or(ERR_TRANSPORT)?)
                                .stderr(Stdio::piped());
                            if options.modeling {
                                cmd.env("NARWHAL_AUTOMATION_MODELING", "reviewed-v1");
                            }
                            child_fds(&mut cmd, vec![fd]);
                            let mut server = cmd.spawn().map_err(|_| ERR_TRANSPORT)?;
                            drop(sock);
                            let stdin = server.stdin.take().ok_or(ERR_TRANSPORT)?;
                            let err = server.stderr.take().ok_or(ERR_TRANSPORT)?;
                            set_nonblocking(stdin.as_raw_fd(), true);
                            set_nonblocking(err.as_raw_fd(), true);
                            server_in = Some(stdin);
                            server_err = Some(err);
                            children.push(server);
                        }
                    }
                    b'l' => {
                        let Some(sock) = life_parent.as_mut() else {
                            continue;
                        };
                        match sock.read(&mut buf[..1]) {
                            Ok(0) => {
                                let _ = writeln!(stderr, "{MSG_SESSION_CLOSED}");
                                return Ok(0);
                            }
                            Ok(_) => return Err(ERR_LIFETIME),
                            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                            Err(_) => return Err(ERR_TRANSPORT),
                        }
                    }
                    b'g' => {
                        let Some(err) = server_err.as_mut() else {
                            continue;
                        };
                        match err.read(&mut buf) {
                            Ok(0) => server_err = None,
                            Ok(n) => filter.feed(&buf[..n], &mut stderr),
                            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                            Err(_) => return Err(ERR_TRANSPORT),
                        }
                    }
                    b'w' => {
                        let Some(w) = server_in.as_mut() else {
                            continue;
                        };
                        let end = pending.len().min(4096);
                        match w.write(&pending[..end]) {
                            Ok(sent) => {
                                pending.drain(..sent);
                            }
                            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                            Err(_) => return Err(ERR_TRANSPORT),
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn options_match_the_python_argparse_contract() {
        assert_eq!(
            parse_options(&args(&["--read-only"])),
            Ok(Options {
                modeling: false,
                startup_timeout: 60.0
            })
        );
        assert_eq!(
            parse_options(&args(&["--modeling", "--startup-timeout", "5"])),
            Ok(Options {
                modeling: true,
                startup_timeout: 5.0
            })
        );
        assert_eq!(
            parse_options(&args(&["--read-only", "--startup-timeout=120"]))
                .unwrap()
                .startup_timeout,
            120.0
        );
        assert!(parse_options(&args(&[])).is_err(), "authority is required");
        assert!(parse_options(&args(&["--read-only", "--modeling"])).is_err());
        for bad in ["0.5", "121", "x"] {
            assert!(parse_options(&args(&["--read-only", "--startup-timeout", bad])).is_err());
        }
        assert!(parse_options(&args(&["--read-only", "--root", "/x"])).is_err());
    }

    #[test]
    fn root_comes_only_from_the_staged_location() {
        let k = "linux-x86_64";
        assert_eq!(
            root_from_exe(
                Path::new("/r/runtime/linux-x86_64/bin/narwhal-automation"),
                k
            ),
            Ok(PathBuf::from("/r"))
        );
        assert_eq!(
            root_from_exe(
                Path::new("/r/artifacts/automation/linux-x86_64/narwhal-automation"),
                k
            ),
            Ok(PathBuf::from("/r"))
        );
        for bad in [
            "/r/native/automation_core/target/release/narwhal-automation",
            "/r/runtime/linux-arm64/bin/narwhal-automation",
            "/usr/bin/narwhal-automation",
            "/Applications/Narwhal 3D.app/Contents/MacOS/narwhal-automation",
        ] {
            assert_eq!(
                root_from_exe(Path::new(bad), k),
                Err(ERR_NOT_IN_RUNTIME),
                "{bad}"
            );
        }
    }

    #[test]
    fn macos_app_bundle_root_is_contents() {
        let k = "macos-arm64";
        assert_eq!(
            root_from_exe(
                Path::new("/Applications/Narwhal 3D.app/Contents/MacOS/narwhal-automation"),
                k
            ),
            Ok(PathBuf::from("/Applications/Narwhal 3D.app/Contents"))
        );
        assert_eq!(
            root_from_exe(
                Path::new("/r/runtime/macos-arm64/bin/narwhal-automation"),
                k
            ),
            Ok(PathBuf::from("/r"))
        );
        assert_eq!(
            root_from_exe(
                Path::new("/r/artifacts/automation/macos-arm64/narwhal-automation"),
                k
            ),
            Ok(PathBuf::from("/r"))
        );
        // A flat executable tree is not an app bundle, and the bundle path does
        // not stand in for a Linux key's fixed runtime locations.
        assert_eq!(
            root_from_exe(
                Path::new("/Applications/Narwhal 3D.app/Contents/MacOS/narwhal-automation"),
                "linux-x86_64"
            ),
            Err(ERR_NOT_IN_RUNTIME)
        );
        assert_eq!(
            root_from_exe(Path::new("/r/Contents/MacOS/narwhal-automation"), k),
            Err(ERR_NOT_IN_RUNTIME)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn runtime_key_names_macos() {
        let key = runtime_key().unwrap();
        assert!(
            key == "macos-arm64" || key == "macos-x86_64",
            "unexpected macOS runtime key: {key}"
        );
    }
}
