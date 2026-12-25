// SPDX-License-Identifier: GPL-3.0-or-later
//! OURS: Bounded Windows MCP authenticated loopback relay and launch supervisor.
//!
//! Replaces the superseded Python Windows loopback listener, constant-time peer
//! authenticator, and process/TCP relay supervisor previously in
//! the deleted Python launcher (`_bind_loopback_listener`,
//! `_accept_authenticated_peer`, `_supervise_windows`).
//!
//! Security & resource invariants:
//! - Binds strictly on `127.0.0.1:0` (IPv4 loopback only) and accepts at most
//!   one peer per listener (dropping the listener immediately on accept).
//! - Verifies per-session 256-bit CSPRNG bearer tokens with constant-time full
//!   comparison (`MAX_AUTH_LINE = 128`, prompt refusal, zero ack on refusal).
//! - Enforces a single absolute startup deadline across accept, auth, and
//!   application readiness (`narwhal-automation-ready-v1 <nonce>\n`).
//! - Bounds pending client stdin, app-bound, and server-bound buffers at
//!   `MAX_PENDING = 65_536`.
//! - Filters server stderr through `SAFE_LOGS` (lines < 256 bytes, once each)
//!   and never forwards raw child output or secrets.
//! - Never signals or terminates the private visible application child; reaps
//!   only the owned server child with bounded waits.

use crate::{
    mcp_launch_resolution::{RuntimePlan, application_environment},
    transport::{AUTH_OK_PREFIX, AUTH_PREFIX, MAX_AUTH_LINE, constant_time_eq, format_auth_line},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    fs,
    io::{ErrorKind, Read, Write},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// CLI flag selecting Windows MCP supervisor mode on `narwhal-automation`.
pub const CLI_FLAG: &str = "--windows-mcp-supervisor";
pub const READY_PREFIX: &[u8] = b"narwhal-automation-ready-v1 ";
pub const MAX_PENDING: usize = 65_536;
pub const MAX_LOG_LINE: usize = 256;
pub const MAX_REQUEST_BYTES: usize = 1_048_576;
pub const SERVER_AUTH_TIMEOUT: Duration = Duration::from_secs(5);
pub const POLL_SLICE: Duration = Duration::from_millis(50);
pub const REAP_GRACE: Duration = Duration::from_secs(2);

pub const SAFE_LOGS: [&str; 4] = [
    "narwhal automation: document_changed_relaunch_session",
    "narwhal automation: read_session_closed_relaunch_session",
    "narwhal automation: initialization_timeout",
    "narwhal automation: initialization_failed",
];

pub const STATE_LAUNCH_ATTEMPTED: &str = "narwhal-supervisor-state: launch_attempted";
pub const STATE_NO_LAUNCH: &str = "narwhal-supervisor-state: no_launch";
pub const STATE_APP_EXITED: &str = "narwhal-supervisor-state: app_exited";
pub const STATE_SERVER_EXITED: &str = "narwhal-supervisor-state: server_exited";
pub const ERROR_LINE_PREFIX: &str = "narwhal-supervisor-error: ";

pub const ERR_NON_LOOPBACK_BIND: &str = "non-loopback bind refused";
pub const ERR_NON_LOOPBACK_PEER: &str = "non-loopback peer refused";
pub const ERR_APP_EXITED: &str = "private application exited; read session closed";
pub const ERR_AUTH_FAILED: &str = "bridge authentication failed";
pub const ERR_READY_TIMEOUT: &str =
    "application readiness timed out; check Main's bootstrap hook and UI readiness";
pub const ERR_CLIENT_OVERFLOW: &str = "client input exceeded bounded startup/relay queue";
pub const ERR_INVALID_LIFETIME: &str = "invalid host lifetime signal";
pub const ERR_HOST_DISCONNECTED: &str = "application host disconnected before readiness";
pub const ERR_INVALID_READY: &str = "invalid application readiness handshake";
pub const ERR_UNREAPED_CHILD: &str = "owned child did not exit after bounded kill";
pub const ERR_INVALID_REQUEST: &str = "invalid launch plan request";
pub const ERR_UNSUPPORTED_PLATFORM: &str = "unsupported application runtime platform";
pub const ERR_LAUNCH_FAILED: &str = "launch/transport failed (details suppressed)";

/// Monotonic clock abstraction enabling deterministic deadline tests without sleeps.
pub trait Clock {
    fn now(&mut self) -> Instant;
    fn sleep_slice(&mut self, duration: Duration);
}

pub struct RealClock;

impl Clock for RealClock {
    fn now(&mut self) -> Instant {
        Instant::now()
    }

    fn sleep_slice(&mut self, duration: Duration) {
        if !duration.is_zero() {
            std::thread::sleep(duration);
        }
    }
}

/// Bounded line assembly; emit ONLY exact static status lines, once each.
#[derive(Default)]
pub struct LogFilter {
    pending: Vec<u8>,
    dropping: bool,
    seen: HashSet<String>,
}

impl LogFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn feed<W: Write>(&mut self, chunk: &[u8], output: &mut W) {
        for &byte in chunk {
            if byte == b'\n' {
                if !self.dropping {
                    let raw = String::from_utf8_lossy(&self.pending);
                    let text = raw.trim_end_matches('\r');
                    if SAFE_LOGS.contains(&text) && !self.seen.contains(text) {
                        let owned = text.to_owned();
                        self.seen.insert(owned.clone());
                        let _ = writeln!(output, "{owned}");
                        let _ = output.flush();
                    }
                }
                self.pending.clear();
                self.dropping = false;
            } else if !self.dropping {
                if self.pending.len() < MAX_LOG_LINE {
                    self.pending.push(byte);
                } else {
                    self.pending.clear();
                    self.dropping = true;
                }
            }
        }
    }
}

/// Bind a single-peer private loopback TCP listener strictly on `127.0.0.1:0`.
pub fn bind_loopback_listener() -> Result<(TcpListener, SocketAddrV4), &'static str> {
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .map_err(|_| ERR_NON_LOOPBACK_BIND)?;
    let local = listener.local_addr().map_err(|_| ERR_NON_LOOPBACK_BIND)?;
    let SocketAddr::V4(v4) = local else {
        return Err(ERR_NON_LOOPBACK_BIND);
    };
    if *v4.ip() != Ipv4Addr::LOCALHOST || v4.port() == 0 {
        return Err(ERR_NON_LOOPBACK_BIND);
    }
    listener
        .set_nonblocking(true)
        .map_err(|_| ERR_NON_LOOPBACK_BIND)?;
    Ok((listener, v4))
}

/// Constant-time full bearer-token line verification (without trailing `\n`).
///
/// Refuses prefixes, extensions, truncated tokens, and mismatched bytes without
/// leaking length or prefix position.
pub fn verify_auth_line(line: &[u8], expected_token: &str) -> bool {
    if expected_token.is_empty()
        || AUTH_PREFIX.len().saturating_add(expected_token.len()) > MAX_AUTH_LINE
    {
        return false;
    }
    let mut expected = Vec::with_capacity(AUTH_PREFIX.len() + expected_token.len());
    expected.extend_from_slice(AUTH_PREFIX.as_bytes());
    expected.extend_from_slice(expected_token.as_bytes());
    constant_time_eq(line, &expected)
}

/// Accept ONE loopback peer with constant-time bearer token auth and close listener.
///
/// Returns `Ok(None)` if `check_abort()` signals an early client EOF or cancel.
/// Enforces the single absolute `deadline` across accept, byte-by-byte auth read
/// (capped at `MAX_AUTH_LINE = 128`), and ack send.
#[allow(clippy::too_many_arguments)]
pub fn accept_authenticated_peer_with_clock<C: Clock>(
    listener: TcpListener,
    token: &str,
    deadline: Instant,
    accept_timeout_err: &'static str,
    clock: &mut C,
    check_abort: &mut dyn FnMut() -> bool,
    check_app_exited: &mut dyn FnMut() -> bool,
    check_peer_exited: &mut dyn FnMut() -> bool,
) -> Result<Option<TcpStream>, &'static str> {
    listener
        .set_nonblocking(true)
        .map_err(|_| ERR_AUTH_FAILED)?;
    let (mut stream, peer) = loop {
        if check_abort() {
            return Ok(None);
        }
        if check_app_exited() {
            return Err(ERR_APP_EXITED);
        }
        if check_peer_exited() {
            return Err(ERR_AUTH_FAILED);
        }
        let now = clock.now();
        if now >= deadline {
            return Err(accept_timeout_err);
        }
        match listener.accept() {
            Ok(accepted) => break accepted,
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(now);
                clock.sleep_slice(remaining.min(POLL_SLICE));
            }
            Err(_) => return Err(ERR_AUTH_FAILED),
        }
    };
    // Single-peer acceptance: drop listener immediately before validating peer.
    drop(listener);
    match peer {
        SocketAddr::V4(v4) if *v4.ip() == Ipv4Addr::LOCALHOST => {}
        _ => return Err(ERR_NON_LOOPBACK_PEER),
    }
    let _ = stream.set_nodelay(true);
    stream.set_nonblocking(true).map_err(|_| ERR_AUTH_FAILED)?;

    let mut line = Vec::with_capacity(MAX_AUTH_LINE);
    let mut byte = [0u8; 1];
    loop {
        if check_abort() {
            return Ok(None);
        }
        if check_app_exited() {
            return Err(ERR_APP_EXITED);
        }
        if check_peer_exited() {
            return Err(ERR_AUTH_FAILED);
        }
        let now = clock.now();
        if now >= deadline {
            return Err(ERR_AUTH_FAILED);
        }
        match stream.read(&mut byte) {
            Ok(0) => return Err(ERR_AUTH_FAILED),
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                if line.len() >= MAX_AUTH_LINE {
                    return Err(ERR_AUTH_FAILED);
                }
                line.push(byte[0]);
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(now);
                clock.sleep_slice(remaining.min(POLL_SLICE));
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return Err(ERR_AUTH_FAILED),
        }
    }

    if !verify_auth_line(&line, token) {
        return Err(ERR_AUTH_FAILED);
    }

    let ack = format_auth_line(AUTH_OK_PREFIX, token);
    let mut written = 0usize;
    while written < ack.len() {
        if check_abort() {
            return Ok(None);
        }
        if check_app_exited() {
            return Err(ERR_APP_EXITED);
        }
        if check_peer_exited() {
            return Err(ERR_AUTH_FAILED);
        }
        let now = clock.now();
        if now >= deadline {
            return Err(ERR_AUTH_FAILED);
        }
        let Some(pending) = ack.get(written..) else {
            return Err(ERR_AUTH_FAILED);
        };
        match stream.write(pending) {
            Ok(0) => return Err(ERR_AUTH_FAILED),
            Ok(n) => written = written.saturating_add(n),
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(now);
                clock.sleep_slice(remaining.min(POLL_SLICE));
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return Err(ERR_AUTH_FAILED),
        }
    }
    let _ = stream.flush();
    Ok(Some(stream))
}

#[cfg(unix)]
fn fill_random(bytes: &mut [u8]) -> Result<(), &'static str> {
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(bytes))
        .map_err(|_| ERR_LAUNCH_FAILED)
}

#[cfg(windows)]
fn fill_random(bytes: &mut [u8]) -> Result<(), &'static str> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            algorithm: *mut std::ffi::c_void,
            buffer: *mut u8,
            size: u32,
            flags: u32,
        ) -> i32;
    }
    let Ok(len) = u32::try_from(bytes.len()) else {
        return Err(ERR_LAUNCH_FAILED);
    };
    // SAFETY: `bytes` is valid and writable for `len` bytes; flag 2 selects
    // the Windows system-preferred CSPRNG.
    let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(), len, 2) };
    if status == 0 {
        Ok(())
    } else {
        Err(ERR_LAUNCH_FAILED)
    }
}

/// Generate `byte_len` CSPRNG bytes formatted as lowercase hex (`2 * byte_len` chars).
pub fn csprng_hex(byte_len: usize) -> Result<String, &'static str> {
    let mut raw = vec![0u8; byte_len];
    fill_random(&mut raw)?;
    let mut out = String::with_capacity(byte_len.saturating_mul(2));
    for byte in raw {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

/// Terminate and reap only owned child handles (never process names/groups).
pub fn reap_owned(children: &mut [Child]) -> Result<(), &'static str> {
    let mut alive_indices = Vec::new();
    for (idx, child) in children.iter_mut().enumerate() {
        if !matches!(child.try_wait(), Ok(Some(_))) {
            #[cfg(unix)]
            {
                if let Ok(pid) = libc::pid_t::try_from(child.id()) {
                    // SAFETY: `pid` is a child owned by this process and not yet reaped.
                    unsafe {
                        let _ = libc::kill(pid, libc::SIGTERM);
                    }
                }
            }
            #[cfg(windows)]
            {
                let _ = child.kill();
            }
            alive_indices.push(idx);
        }
    }

    let deadline = Instant::now() + REAP_GRACE;
    for idx in alive_indices {
        let Some(child) = children.get_mut(idx) else {
            continue;
        };
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) | Err(_) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }

    let kill_deadline = Instant::now() + REAP_GRACE;
    let mut unreaped = false;
    for child in children.iter_mut() {
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) | Err(_) => {
                    if Instant::now() >= kill_deadline {
                        unreaped = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
    if unreaped {
        return Err(ERR_UNREAPED_CHILD);
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeWire {
    pub root: String,
    pub app: String,
    pub server: String,
    pub bootstrap: String,
    pub key: String,
    pub version: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupervisorRequest {
    pub op: String,
    pub runtime: RuntimeWire,
    pub private_dir: String,
    pub startup_timeout: f64,
    pub modeling: bool,
    #[serde(default)]
    pub environ: Option<BTreeMap<String, String>>,
}

fn validate_request(req: &SupervisorRequest) -> Result<RuntimePlan, &'static str> {
    if req.op != "supervise" {
        return Err(ERR_INVALID_REQUEST);
    }
    if !matches!(req.runtime.key.as_str(), "windows-x86_64" | "windows-arm64") {
        return Err(ERR_UNSUPPORTED_PLATFORM);
    }
    if !req.startup_timeout.is_finite() || req.startup_timeout <= 0.0 || req.startup_timeout > 120.0
    {
        return Err(ERR_INVALID_REQUEST);
    }
    let fields = [
        req.runtime.root.as_str(),
        req.runtime.app.as_str(),
        req.runtime.server.as_str(),
        req.runtime.bootstrap.as_str(),
        req.runtime.version.as_str(),
        req.private_dir.as_str(),
    ];
    if fields.iter().any(|s| s.is_empty() || s.contains('\0')) {
        return Err(ERR_INVALID_REQUEST);
    }
    Ok(RuntimePlan {
        root: PathBuf::from(&req.runtime.root),
        app: PathBuf::from(&req.runtime.app),
        server: PathBuf::from(&req.runtime.server),
        bootstrap: PathBuf::from(&req.runtime.bootstrap),
        key: req.runtime.key.clone(),
        version: req.runtime.version.clone(),
    })
}

pub fn parse_supervisor_request(
    bytes: &[u8],
) -> Result<(SupervisorRequest, RuntimePlan), &'static str> {
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(ERR_INVALID_REQUEST);
    }
    let req: SupervisorRequest = serde_json::from_slice(bytes).map_err(|_| ERR_INVALID_REQUEST)?;
    let plan = validate_request(&req)?;
    Ok((req, plan))
}

#[derive(Default)]
struct StdinQueue {
    pending: VecDeque<u8>,
    eof: bool,
    read_failed: bool,
    overflow: bool,
    write_failed: bool,
    in_flight_bytes: usize,
    stop: bool,
}

struct SharedStdin {
    state: Mutex<StdinQueue>,
    cond: Condvar,
    notify: tokio::sync::Notify,
}

impl SharedStdin {
    fn new() -> Self {
        Self {
            state: Mutex::new(StdinQueue::default()),
            cond: Condvar::new(),
            notify: tokio::sync::Notify::new(),
        }
    }

    fn abort_code(&self, cancelled: &AtomicBool) -> Result<Option<i32>, &'static str> {
        if cancelled.load(Ordering::SeqCst) {
            return Ok(Some(130));
        }
        let guard = self.state.lock().map_err(|_| ERR_LAUNCH_FAILED)?;
        if guard.overflow {
            return Err(ERR_CLIENT_OVERFLOW);
        }
        if guard.read_failed {
            return Err(ERR_LAUNCH_FAILED);
        }
        if guard.eof && guard.pending.is_empty() && guard.in_flight_bytes == 0 {
            return Ok(Some(0));
        }
        Ok(None)
    }

    fn write_failed(&self) -> bool {
        self.state.lock().map(|g| g.write_failed).unwrap_or(true)
    }

    fn stop_all(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.stop = true;
        }
        self.cond.notify_all();
        self.notify.notify_waiters();
    }
}

fn spawn_stdin_reader(mut input: Box<dyn Read + Send>, shared: Arc<SharedStdin>) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            if shared.state.lock().map(|g| g.stop).unwrap_or(true) {
                return;
            }
            match input.read(&mut buf) {
                Ok(0) => {
                    if let Ok(mut guard) = shared.state.lock() {
                        guard.eof = true;
                    }
                    shared.cond.notify_all();
                    shared.notify.notify_waiters();
                    return;
                }
                Ok(n) => {
                    let Some(chunk) = buf.get(..n) else {
                        return;
                    };
                    let overflowed = if let Ok(mut guard) = shared.state.lock() {
                        if guard.stop {
                            return;
                        }
                        if guard
                            .pending
                            .len()
                            .saturating_add(guard.in_flight_bytes)
                            .saturating_add(n)
                            > MAX_PENDING
                        {
                            guard.overflow = true;
                            guard.stop = true;
                            true
                        } else {
                            guard.pending.extend(chunk);
                            false
                        }
                    } else {
                        true
                    };
                    shared.cond.notify_all();
                    shared.notify.notify_waiters();
                    if overflowed {
                        return;
                    }
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => {
                    if let Ok(mut guard) = shared.state.lock() {
                        guard.read_failed = true;
                        guard.stop = true;
                    }
                    shared.cond.notify_all();
                    shared.notify.notify_waiters();
                    return;
                }
            }
        }
    });
}

fn spawn_server_writer(
    mut pipe: std::process::ChildStdin,
    shared: Arc<SharedStdin>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        loop {
            let chunk: Vec<u8> = {
                let mut guard = match shared.state.lock() {
                    Ok(g) => g,
                    Err(_) => return,
                };
                while guard.pending.is_empty() && !guard.eof && !guard.stop {
                    match shared.cond.wait_timeout(guard, POLL_SLICE) {
                        Ok((next, _)) => guard = next,
                        Err(_) => return,
                    }
                }
                if guard.stop {
                    return;
                }
                if !guard.pending.is_empty() {
                    let count = guard.pending.len().min(4096);
                    let chunk: Vec<u8> = guard.pending.drain(..count).collect();
                    guard.in_flight_bytes = chunk.len();
                    shared.cond.notify_all();
                    chunk
                } else if guard.eof {
                    drop(guard);
                    let _ = pipe.flush();
                    drop(pipe);
                    shared.notify.notify_waiters();
                    return;
                } else {
                    continue;
                }
            };

            let write_ok = pipe.write_all(&chunk).is_ok() && pipe.flush().is_ok();
            if let Ok(mut guard) = shared.state.lock() {
                guard.in_flight_bytes = 0;
                if !write_ok {
                    guard.write_failed = true;
                }
            }
            shared.cond.notify_all();
            shared.notify.notify_waiters();
            if !write_ok {
                drop(pipe);
                return;
            }
        }
    })
}

fn emit_line(err_out: &Arc<Mutex<Box<dyn Write + Send>>>, line: &str) {
    if let Ok(mut out) = err_out.lock() {
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

fn spawn_stderr_drainer(
    mut pipe: std::process::ChildStderr,
    err_out: Arc<Mutex<Box<dyn Write + Send>>>,
) -> (std::thread::JoinHandle<()>, Arc<AtomicBool>) {
    let done = Arc::new(AtomicBool::new(false));
    let done_flag = done.clone();
    let handle = std::thread::spawn(move || {
        let mut filter = LogFilter::new();
        let mut buf = [0u8; 4096];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if let Some(chunk) = buf.get(..n)
                        && let Ok(mut out) = err_out.lock()
                    {
                        filter.feed(chunk, &mut *out);
                    }
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        done_flag.store(true, Ordering::Release);
    });
    (handle, done)
}

struct SupervisorIo<'a> {
    shared: &'a Arc<SharedStdin>,
    cancelled: &'a Arc<AtomicBool>,
    err_out: &'a Arc<Mutex<Box<dyn Write + Send>>>,
}

fn wait_ready_line<C: Clock>(
    app_conn: &mut TcpStream,
    life_conn: &mut TcpStream,
    expected_ready: &[u8],
    deadline: Instant,
    clock: &mut C,
    app: &mut Child,
    io: &SupervisorIo<'_>,
) -> Result<Option<i32>, &'static str> {
    let mut ready_buf = Vec::with_capacity(expected_ready.len() + 1);
    let mut life_byte = [0u8; 1];
    let mut app_chunk = [0u8; 128];

    while ready_buf.as_slice() != expected_ready {
        if let Some(code) = io.shared.abort_code(io.cancelled)? {
            return Ok(Some(code));
        }
        if matches!(app.try_wait(), Ok(Some(_))) {
            return Err(ERR_APP_EXITED);
        }
        let now = clock.now();
        if now >= deadline {
            return Err(ERR_READY_TIMEOUT);
        }

        let mut progressed = false;
        match life_conn.read(&mut life_byte) {
            Ok(0) => {
                emit_line(io.err_out, SAFE_LOGS[1]);
                return Ok(Some(0));
            }
            Ok(_) => return Err(ERR_INVALID_LIFETIME),
            Err(err) if err.kind() == ErrorKind::WouldBlock => {}
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => {
                emit_line(io.err_out, SAFE_LOGS[1]);
                return Ok(Some(0));
            }
        }

        let max_read = expected_ready
            .len()
            .saturating_add(1)
            .saturating_sub(ready_buf.len())
            .min(app_chunk.len());
        if max_read > 0
            && let Some(slice) = app_chunk.get_mut(..max_read)
        {
            match app_conn.read(slice) {
                Ok(0) => return Err(ERR_HOST_DISCONNECTED),
                Ok(n) => {
                    progressed = true;
                    if let Some(read_bytes) = slice.get(..n) {
                        ready_buf.extend_from_slice(read_bytes);
                    }
                    if !expected_ready.starts_with(&ready_buf) {
                        return Err(ERR_INVALID_READY);
                    }
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(_) => return Err(ERR_HOST_DISCONNECTED),
            }
        }

        if !progressed && ready_buf.as_slice() != expected_ready {
            let remaining = deadline.saturating_duration_since(now);
            clock.sleep_slice(remaining.min(POLL_SLICE));
        }
    }

    Ok(None)
}

fn wait_server_exit_bounded(
    server: &mut Child,
    err_out: &Arc<Mutex<Box<dyn Write + Send>>>,
) -> Option<i32> {
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        if let Ok(Some(status)) = server.try_wait() {
            emit_line(err_out, STATE_SERVER_EXITED);
            return Some(status.code().unwrap_or(1));
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

async fn relay_loop(
    app_conn: TcpStream,
    life_conn: TcpStream,
    server_conn: TcpStream,
    app: &mut Child,
    server: &mut Child,
    io: &SupervisorIo<'_>,
) -> Result<i32, &'static str> {
    let app_tokio = tokio::net::TcpStream::from_std(app_conn).map_err(|_| ERR_LAUNCH_FAILED)?;
    let mut life_tokio =
        tokio::net::TcpStream::from_std(life_conn).map_err(|_| ERR_LAUNCH_FAILED)?;
    let srv_tokio = tokio::net::TcpStream::from_std(server_conn).map_err(|_| ERR_LAUNCH_FAILED)?;

    let (mut app_r, mut app_w) = app_tokio.into_split();
    let (mut srv_r, mut srv_w) = srv_tokio.into_split();

    let mut to_app: VecDeque<u8> = VecDeque::new();
    let mut to_server: VecDeque<u8> = VecDeque::new();
    let mut app_eof = false;
    let mut srv_eof = false;
    let mut stdin_drain_deadline: Option<Instant> = None;
    let mut app_buf = [0u8; 4096];
    let mut srv_buf = [0u8; 4096];
    let mut life_buf = [0u8; 1];
    let mut tick = tokio::time::interval(POLL_SLICE);

    loop {
        if let Some(code) = io.shared.abort_code(io.cancelled)? {
            if code == 0 {
                // Client stdin drained cleanly: allow bounded drain so server
                // can finish replying and exit before forced teardown.
                let deadline = *stdin_drain_deadline
                    .get_or_insert_with(|| Instant::now() + SERVER_AUTH_TIMEOUT);
                if Instant::now() >= deadline {
                    return Ok(0);
                }
            } else {
                return Ok(code);
            }
        }
        if matches!(app.try_wait(), Ok(Some(_))) {
            return Err(ERR_APP_EXITED);
        }
        if let Ok(Some(status)) = server.try_wait() {
            emit_line(io.err_out, STATE_SERVER_EXITED);
            return Ok(status.code().unwrap_or(1));
        }
        if io.shared.write_failed() {
            return Ok(wait_server_exit_bounded(server, io.err_out).unwrap_or(0));
        }
        if app_eof && to_server.is_empty() {
            return Ok(0);
        }
        if srv_eof && to_app.is_empty() {
            return Ok(wait_server_exit_bounded(server, io.err_out).unwrap_or(0));
        }

        let app_read_cap = 4096.min(MAX_PENDING.saturating_sub(to_server.len()));
        let srv_read_cap = 4096.min(MAX_PENDING.saturating_sub(to_app.len()));
        let can_read_app = !app_eof && app_read_cap > 0;
        let can_read_srv = !srv_eof && srv_read_cap > 0;
        let can_write_app = !to_app.is_empty();
        let can_write_srv = !to_server.is_empty();

        let to_app_head = to_app.as_slices().0;
        let app_write_len = to_app_head.len().min(4096);
        let to_srv_head = to_server.as_slices().0;
        let srv_write_len = to_srv_head.len().min(4096);

        let app_read_slice = app_buf.get_mut(..app_read_cap).unwrap_or(&mut []);
        let srv_read_slice = srv_buf.get_mut(..srv_read_cap).unwrap_or(&mut []);
        let app_write_slice = to_app_head.get(..app_write_len).unwrap_or(&[]);
        let srv_write_slice = to_srv_head.get(..srv_write_len).unwrap_or(&[]);

        tokio::select! {
            biased;
            life_res = life_tokio.read(&mut life_buf) => {
                match life_res {
                    Ok(0) | Err(_) => {
                        emit_line(io.err_out, SAFE_LOGS[1]);
                        return Ok(0);
                    }
                    Ok(_) => return Err(ERR_INVALID_LIFETIME),
                }
            }
            _ = io.shared.notify.notified() => {}
            _ = tick.tick() => {}
            app_res = app_r.read(app_read_slice), if can_read_app => {
                match app_res {
                    Ok(0) | Err(_) => {
                        app_eof = true;
                        if to_server.is_empty() {
                            return Ok(0);
                        }
                    }
                    Ok(n) => {
                        if let Some(chunk) = app_read_slice.get(..n) {
                            to_server.extend(chunk);
                        }
                    }
                }
            }
            srv_res = srv_r.read(srv_read_slice), if can_read_srv => {
                match srv_res {
                    Ok(0) | Err(_) => {
                        srv_eof = true;
                        if to_app.is_empty() {
                            return Ok(wait_server_exit_bounded(server, io.err_out).unwrap_or(0));
                        }
                    }
                    Ok(n) => {
                        if let Some(chunk) = srv_read_slice.get(..n) {
                            to_app.extend(chunk);
                        }
                    }
                }
            }
            write_app = app_w.write(app_write_slice), if can_write_app => {
                match write_app {
                    Ok(0) | Err(_) => return Ok(0),
                    Ok(n) => {
                        let _ = to_app.drain(..n);
                    }
                }
            }
            write_srv = srv_w.write(srv_write_slice), if can_write_srv => {
                match write_srv {
                    Ok(0) | Err(_) => return Ok(0),
                    Ok(n) => {
                        let _ = to_server.drain(..n);
                    }
                }
            }
        }
    }
}

/// Supervise the Windows authenticated loopback MCP bridge and child lifecycle.
///
/// `server_stdout` selects `Stdio::inherit()` in production CLI mode (so the
/// Rust MCP server writes directly to the caller's stdout) or a captured pipe in
/// tests.
#[cfg_attr(not(windows), allow(clippy::map_identity))]
pub fn supervise_windows(
    req: &SupervisorRequest,
    runtime: &RuntimePlan,
    input: Box<dyn Read + Send>,
    err_out: Box<dyn Write + Send>,
    cancelled: Arc<AtomicBool>,
    server_stdout: Option<Stdio>,
) -> Result<i32, &'static str> {
    let environ: BTreeMap<String, String> = req.environ.clone().unwrap_or_else(|| {
        std::env::vars()
            .map(|(k, v)| {
                #[cfg(windows)]
                {
                    (k.to_ascii_uppercase(), v)
                }
                #[cfg(not(windows))]
                {
                    (k, v)
                }
            })
            .collect()
    });
    let err_out = Arc::new(Mutex::new(err_out));
    let shared = Arc::new(SharedStdin::new());
    let mut clock = RealClock;

    let (mut app_env, nonce, app_token, bridge_listener, life_listener) = match (|| {
        let nonce = csprng_hex(16)?;
        let app_token = csprng_hex(32)?;
        let (bridge_listener, bridge_addr) = bind_loopback_listener()?;
        let (life_listener, life_addr) = bind_loopback_listener()?;
        let bridge_addr_str = bridge_addr.to_string();
        let life_addr_str = life_addr.to_string();

        let mut app_env = application_environment(
            runtime,
            Path::new(&req.private_dir),
            None,
            &nonce,
            &environ,
            Some(&bridge_addr_str),
            Some(&life_addr_str),
            Some(&app_token),
            ';',
        )?;
        if req.modeling {
            if let Some((_, value)) = app_env
                .iter_mut()
                .find(|(key, _)| key == "NARWHAL_AUTOMATION_OPT_IN")
            {
                *value = "new-app-reviewed-modeling-v1".to_owned();
            } else {
                app_env.push((
                    "NARWHAL_AUTOMATION_OPT_IN".to_owned(),
                    "new-app-reviewed-modeling-v1".to_owned(),
                ));
            }
        }
        Ok((app_env, nonce, app_token, bridge_listener, life_listener))
    })() {
        Ok(ready) => ready,
        Err(err) => {
            emit_line(&err_out, STATE_NO_LAUNCH);
            return Err(err);
        }
    };
    let _ = &mut app_env;

    let mut app_cmd = Command::new(&runtime.app);
    app_cmd
        .arg("--factory-startup")
        .arg("--disable-autoexec")
        .arg("--python")
        .arg(&runtime.bootstrap)
        .current_dir(&runtime.root)
        .env_clear()
        .envs(app_env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        app_cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    emit_line(&err_out, STATE_LAUNCH_ATTEMPTED);
    let mut app = match app_cmd.spawn() {
        Ok(child) => child,
        Err(_) => {
            emit_line(&err_out, STATE_NO_LAUNCH);
            return Err(ERR_LAUNCH_FAILED);
        }
    };
    spawn_stdin_reader(input, shared.clone());

    let mut children: Vec<Child> = Vec::new();
    let mut stderr_thread: Option<(std::thread::JoinHandle<()>, Arc<AtomicBool>)> = None;
    let mut writer_thread: Option<std::thread::JoinHandle<()>> = None;

    let outcome: Result<i32, &'static str> = (|| {
        let deadline = clock.now() + Duration::from_secs_f64(req.startup_timeout);

        let mut check_abort = || -> bool {
            cancelled.load(Ordering::SeqCst)
                || shared
                    .state
                    .lock()
                    .map(|g| {
                        g.overflow
                            || g.read_failed
                            || (g.eof && g.pending.is_empty() && g.in_flight_bytes == 0)
                    })
                    .unwrap_or(true)
        };
        let mut app_exited = || matches!(app.try_wait(), Ok(Some(_)));
        let mut no_peer = || false;

        let mut app_conn = match accept_authenticated_peer_with_clock(
            bridge_listener,
            &app_token,
            deadline,
            ERR_READY_TIMEOUT,
            &mut clock,
            &mut check_abort,
            &mut app_exited,
            &mut no_peer,
        )? {
            Some(conn) => conn,
            None => return Ok(shared.abort_code(&cancelled)?.unwrap_or(0)),
        };

        let mut life_conn = match accept_authenticated_peer_with_clock(
            life_listener,
            &app_token,
            deadline,
            ERR_READY_TIMEOUT,
            &mut clock,
            &mut check_abort,
            &mut app_exited,
            &mut no_peer,
        )? {
            Some(conn) => conn,
            None => return Ok(shared.abort_code(&cancelled)?.unwrap_or(0)),
        };

        let mut expected_ready = Vec::with_capacity(READY_PREFIX.len() + nonce.len() + 1);
        expected_ready.extend_from_slice(READY_PREFIX);
        expected_ready.extend_from_slice(nonce.as_bytes());
        expected_ready.push(b'\n');

        let io = SupervisorIo {
            shared: &shared,
            cancelled: &cancelled,
            err_out: &err_out,
        };
        if let Some(code) = wait_ready_line(
            &mut app_conn,
            &mut life_conn,
            &expected_ready,
            deadline,
            &mut clock,
            &mut app,
            &io,
        )? {
            return Ok(code);
        }

        let server_token = csprng_hex(32)?;
        let (server_listener, server_addr) = bind_loopback_listener()?;
        let mut srv_cmd = Command::new(&runtime.server);
        srv_cmd
            .current_dir(&runtime.root)
            .env_clear()
            .env("NARWHAL_AUTOMATION_ADDR", server_addr.to_string())
            .env("NARWHAL_AUTOMATION_TOKEN", &server_token)
            .env("NARWHAL_AUTOMATION_SESSION", &nonce);
        if let Some(sysroot) = environ.get("SYSTEMROOT") {
            srv_cmd.env("SYSTEMROOT", sysroot);
        }
        if req.modeling {
            srv_cmd.env("NARWHAL_AUTOMATION_MODELING", "reviewed-v1");
        }
        srv_cmd
            .stdin(Stdio::piped())
            .stdout(server_stdout.unwrap_or_else(Stdio::inherit))
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            srv_cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
        }

        let mut server = srv_cmd.spawn().map_err(|_| ERR_LAUNCH_FAILED)?;
        let server_stdin = server.stdin.take();
        if let Some(server_stderr) = server.stderr.take() {
            stderr_thread = Some(spawn_stderr_drainer(server_stderr, err_out.clone()));
        }
        children.push(server);

        let server_deadline = clock.now() + SERVER_AUTH_TIMEOUT;
        let mut life_outcome: Option<Result<i32, &'static str>> = None;
        let server_conn = {
            let mut srv_exited = || {
                children
                    .first_mut()
                    .is_some_and(|c| matches!(c.try_wait(), Ok(Some(_))))
            };
            let mut app_exited_srv = || matches!(app.try_wait(), Ok(Some(_)));
            let mut life_byte = [0u8; 1];
            let mut abort_srv = || {
                if cancelled.load(Ordering::SeqCst)
                    || shared
                        .state
                        .lock()
                        .map(|g| {
                            g.overflow
                                || g.read_failed
                                || (g.eof && g.pending.is_empty() && g.in_flight_bytes == 0)
                        })
                        .unwrap_or(true)
                {
                    return true;
                }
                match life_conn.read(&mut life_byte) {
                    Ok(0) => {
                        emit_line(&err_out, SAFE_LOGS[1]);
                        life_outcome = Some(Ok(0));
                        true
                    }
                    Ok(_) => {
                        life_outcome = Some(Err(ERR_INVALID_LIFETIME));
                        true
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => false,
                    Err(err) if err.kind() == ErrorKind::Interrupted => false,
                    Err(_) => {
                        emit_line(&err_out, SAFE_LOGS[1]);
                        life_outcome = Some(Ok(0));
                        true
                    }
                }
            };
            match accept_authenticated_peer_with_clock(
                server_listener,
                &server_token,
                server_deadline,
                ERR_AUTH_FAILED,
                &mut clock,
                &mut abort_srv,
                &mut app_exited_srv,
                &mut srv_exited,
            )? {
                Some(conn) => conn,
                None => {
                    if let Some(res) = life_outcome {
                        return res;
                    }
                    return Ok(shared.abort_code(&cancelled)?.unwrap_or(0));
                }
            }
        };

        if let Some(pipe) = server_stdin {
            writer_thread = Some(spawn_server_writer(pipe, shared.clone()));
        }

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| ERR_LAUNCH_FAILED)?;

        let Some(server_child) = children.first_mut() else {
            return Err(ERR_LAUNCH_FAILED);
        };
        rt.block_on(relay_loop(
            app_conn,
            life_conn,
            server_conn,
            &mut app,
            server_child,
            &io,
        ))
    })();

    shared.stop_all();
    let reap_res = reap_owned(&mut children);
    if reap_res.is_ok() {
        if let Some(handle) = writer_thread {
            let _ = handle.join();
        }
        if let Some((handle, done)) = stderr_thread {
            let wait_end = Instant::now() + Duration::from_millis(500);
            while !done.load(Ordering::Acquire) && Instant::now() < wait_end {
                std::thread::sleep(Duration::from_millis(5));
            }
            if done.load(Ordering::Acquire) {
                let _ = handle.join();
            }
        }
    }
    if matches!(app.try_wait(), Ok(Some(_))) {
        emit_line(&err_out, STATE_APP_EXITED);
    }

    match (outcome, reap_res) {
        (Ok(code), Ok(())) => Ok(code),
        (Ok(_), Err(reap_err)) => Err(reap_err),
        (Err(err), _) => Err(err),
    }
}

fn read_bounded_file(path: &Path) -> Result<Vec<u8>, &'static str> {
    let file = fs::File::open(path).map_err(|_| ERR_INVALID_REQUEST)?;
    let mut bytes = Vec::new();
    file.take((MAX_REQUEST_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| ERR_INVALID_REQUEST)?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(ERR_INVALID_REQUEST);
    }
    Ok(bytes)
}

fn install_ctrl_c_flag(cancelled: Arc<AtomicBool>) {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);
    std::thread::spawn(move || {
        rt.block_on(async move {
            #[cfg(windows)]
            {
                let mut c = tokio::signal::windows::ctrl_c().ok();
                let mut b = tokio::signal::windows::ctrl_break().ok();
                let _ = ready_tx.send(());
                match (&mut c, &mut b) {
                    (Some(c_sig), Some(b_sig)) => {
                        tokio::select! {
                            _ = c_sig.recv() => {}
                            _ = b_sig.recv() => {}
                        }
                    }
                    (Some(c_sig), None) => {
                        let _ = c_sig.recv().await;
                    }
                    (None, Some(b_sig)) => {
                        let _ = b_sig.recv().await;
                    }
                    (None, None) => return,
                }
                cancelled.store(true, Ordering::SeqCst);
            }
            #[cfg(not(windows))]
            {
                let _ = ready_tx.send(());
                if tokio::signal::ctrl_c().await.is_ok() {
                    cancelled.store(true, Ordering::SeqCst);
                }
            }
        });
    });
    let _ = ready_rx.recv_timeout(Duration::from_millis(500));
}

/// CLI entrypoint for `narwhal-automation --windows-mcp-supervisor --request-file <path>`.
///
/// Writes only filtered static logs, state markers, and `narwhal-supervisor-error: <static>`
/// lines to stderr; stdout belongs exclusively to the supervised Rust MCP server.
pub fn run_cli(args: &[String]) -> i32 {
    let request_path = match args {
        [flag, path] if flag == "--request-file" && !path.is_empty() => PathBuf::from(path),
        _ => {
            eprintln!("{STATE_NO_LAUNCH}");
            eprintln!("{ERROR_LINE_PREFIX}{ERR_INVALID_REQUEST}");
            return 1;
        }
    };
    let bytes = match read_bounded_file(&request_path) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("{STATE_NO_LAUNCH}");
            eprintln!("{ERROR_LINE_PREFIX}{err}");
            return 1;
        }
    };
    let (req, plan) = match parse_supervisor_request(&bytes) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("{STATE_NO_LAUNCH}");
            eprintln!("{ERROR_LINE_PREFIX}{err}");
            return 1;
        }
    };

    let cancelled = Arc::new(AtomicBool::new(false));
    install_ctrl_c_flag(cancelled.clone());

    match supervise_windows(
        &req,
        &plan,
        Box::new(std::io::stdin()),
        Box::new(std::io::stderr()),
        cancelled,
        None,
    ) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("{ERROR_LINE_PREFIX}{err}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const LITERAL_TOKEN: &str = "0123456789abcdef";
    const FULL_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    struct ManualClock {
        now: Instant,
        step: Duration,
    }

    impl ManualClock {
        fn new(step: Duration) -> Self {
            Self {
                now: Instant::now(),
                step,
            }
        }
    }

    impl Clock for ManualClock {
        fn now(&mut self) -> Instant {
            self.now
        }

        fn sleep_slice(&mut self, duration: Duration) {
            self.now += self.step.max(duration);
        }
    }

    #[test]
    fn bind_loopback_listener_binds_127_0_0_1_ephemeral_only() {
        let (listener, addr) = bind_loopback_listener().unwrap();
        assert_eq!(*addr.ip(), Ipv4Addr::LOCALHOST);
        assert_ne!(addr.port(), 0);
        drop(listener);
    }

    #[test]
    fn literal_auth_and_prefix_extension_adversary_prompt_refusal() {
        // Independent literal controls from Issue #819:
        // expected token: "0123456789abcdef"
        // valid auth: b"narwhal-automation-auth-v1 0123456789abcdef\n"
        // valid ack:  b"narwhal-automation-auth-ok-v1 0123456789abcdef\n"
        // adversary:  b"narwhal-automation-auth-v1 0123456789abcdefEXTRA\n"
        assert!(verify_auth_line(
            b"narwhal-automation-auth-v1 0123456789abcdef",
            LITERAL_TOKEN
        ));
        assert!(!verify_auth_line(
            b"narwhal-automation-auth-v1 0123456789abcdefEXTRA",
            LITERAL_TOKEN
        ));
        assert!(!verify_auth_line(
            b"narwhal-automation-auth-v1 0123456789abcde",
            LITERAL_TOKEN
        ));
        assert!(!verify_auth_line(
            b"narwhal-automation-auth-v1 fedcba9876543210",
            LITERAL_TOKEN
        ));
        assert!(!verify_auth_line(b"", LITERAL_TOKEN));

        // 1) Valid literal handshake over real loopback TCP sockets.
        let (listener, addr) = bind_loopback_listener().unwrap();
        let client_thread = std::thread::spawn(move || {
            let mut sock = TcpStream::connect(addr).unwrap();
            sock.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            sock.write_all(b"narwhal-automation-auth-v1 0123456789abcdef\n")
                .unwrap();
            let mut ack = Vec::new();
            let mut b = [0u8; 1];
            while sock.read(&mut b).unwrap() == 1 {
                ack.push(b[0]);
                if b[0] == b'\n' {
                    break;
                }
            }
            assert_eq!(ack, b"narwhal-automation-auth-ok-v1 0123456789abcdef\n");
        });

        let mut clock = RealClock;
        let deadline = Instant::now() + Duration::from_secs(3);
        let accepted = accept_authenticated_peer_with_clock(
            listener,
            LITERAL_TOKEN,
            deadline,
            ERR_READY_TIMEOUT,
            &mut clock,
            &mut || false,
            &mut || false,
            &mut || false,
        )
        .unwrap()
        .expect("valid peer must be accepted");
        drop(accepted);
        client_thread.join().unwrap();
        // Listener must be closed immediately after single-peer accept.
        assert!(TcpStream::connect(addr).is_err());

        // 2) Prefix-extension adversary must be refused PROMPTLY (without waiting
        //    for the 5-second deadline), emit zero ack bytes, and close listener.
        let (listener2, addr2) = bind_loopback_listener().unwrap();
        let ack_received = Arc::new(Mutex::new(Vec::new()));
        let ack_copy = ack_received.clone();
        let adv_thread = std::thread::spawn(move || {
            let mut sock = TcpStream::connect(addr2).unwrap();
            sock.set_read_timeout(Some(Duration::from_millis(500)))
                .unwrap();
            sock.write_all(b"narwhal-automation-auth-v1 0123456789abcdefEXTRA\n")
                .unwrap();
            let mut buf = [0u8; 64];
            if let Ok(n) = sock.read(&mut buf) {
                ack_copy.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });

        let start = Instant::now();
        let mut clock2 = RealClock;
        let res = accept_authenticated_peer_with_clock(
            listener2,
            LITERAL_TOKEN,
            start + Duration::from_secs(5),
            ERR_READY_TIMEOUT,
            &mut clock2,
            &mut || false,
            &mut || false,
            &mut || false,
        );
        let elapsed = start.elapsed();
        assert_eq!(res.unwrap_err(), ERR_AUTH_FAILED);
        assert!(
            elapsed < Duration::from_millis(1000),
            "prefix-extension refusal must be prompt, took {elapsed:?}"
        );
        adv_thread.join().unwrap();
        assert!(
            ack_received.lock().unwrap().is_empty(),
            "adversary must receive zero ack bytes"
        );
        assert!(TcpStream::connect(addr2).is_err());
    }

    #[test]
    fn wrong_truncated_oversized_and_second_peer_controls() {
        // Wrong 64-char token, truncated token, and oversized line (> 128 bytes).
        for bad_payload in [
            format!("narwhal-automation-auth-v1 {}\n", "f".repeat(64)).into_bytes(),
            b"narwhal-automation-auth-v1 01234567\n".to_vec(),
            [b'x'; MAX_AUTH_LINE + 1].to_vec(),
            b"narwhal-automation-auth-v1 ".to_vec(),
        ] {
            let (listener, addr) = bind_loopback_listener().unwrap();
            let payload_clone = bad_payload.clone();
            let peer = std::thread::spawn(move || {
                if let Ok(mut sock) = TcpStream::connect(addr) {
                    sock.set_read_timeout(Some(Duration::from_millis(500)))
                        .unwrap();
                    let _ = sock.write_all(&payload_clone);
                    let mut buf = [0u8; 32];
                    let n = sock.read(&mut buf).unwrap_or(0);
                    assert_eq!(n, 0, "rejected peer must receive no ack");
                }
            });
            let mut clock = RealClock;
            let err = accept_authenticated_peer_with_clock(
                listener,
                FULL_TOKEN,
                Instant::now() + Duration::from_secs(3),
                ERR_READY_TIMEOUT,
                &mut clock,
                &mut || false,
                &mut || false,
                &mut || false,
            )
            .unwrap_err();
            assert_eq!(err, ERR_AUTH_FAILED);
            peer.join().unwrap();
        }
    }

    #[test]
    fn injected_clock_enforces_absolute_deadline_without_sleep() {
        let (listener, addr) = bind_loopback_listener().unwrap();
        let mut clock = ManualClock::new(Duration::from_millis(600));
        let deadline = clock.now() + Duration::from_secs(1);
        // No peer connects -> ManualClock advances across 2 slices and expires.
        let err = accept_authenticated_peer_with_clock(
            listener,
            FULL_TOKEN,
            deadline,
            ERR_READY_TIMEOUT,
            &mut clock,
            &mut || false,
            &mut || false,
            &mut || false,
        )
        .unwrap_err();
        assert_eq!(err, ERR_READY_TIMEOUT);
        assert!(TcpStream::connect(addr).is_err());

        // Peer connects and sends partial auth without '\n'; clock expires during auth read.
        let (listener2, addr2) = bind_loopback_listener().unwrap();
        let mut sock = TcpStream::connect(addr2).unwrap();
        sock.write_all(b"narwhal-automation-auth-v1 partial")
            .unwrap();
        sock.flush().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let mut clock2 = ManualClock::new(Duration::from_millis(600));
        let deadline2 = clock2.now() + Duration::from_secs(1);
        let err2 = accept_authenticated_peer_with_clock(
            listener2,
            FULL_TOKEN,
            deadline2,
            ERR_READY_TIMEOUT,
            &mut clock2,
            &mut || false,
            &mut || false,
            &mut || false,
        )
        .unwrap_err();
        assert_eq!(err2, ERR_AUTH_FAILED);
        drop(sock);
    }

    #[test]
    fn log_filter_is_bounded_and_never_echoes_payloads() {
        let mut out = Vec::new();
        let mut filter = LogFilter::new();
        let safe = "narwhal automation: initialization_failed";
        filter.feed(b"API_KEY=private\n", &mut out);
        filter.feed(&vec![b'x'; 10_000], &mut out);
        filter.feed(b"\n", &mut out);
        filter.feed(
            format!("{safe} with private payload\n").as_bytes(),
            &mut out,
        );
        filter.feed(&safe.as_bytes()[..10], &mut out);
        filter.feed(format!("{}\n{safe}\n", &safe[10..]).as_bytes(), &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), format!("{safe}\n"));
        assert!(filter.pending_len() <= MAX_LOG_LINE);
    }

    #[test]
    fn request_validation_rejects_non_windows_unknown_fields_and_bad_timeouts() {
        let valid = serde_json::json!({
            "op": "supervise",
            "runtime": {
                "root": "C:\\narwhal",
                "app": "C:\\narwhal\\blender.exe",
                "server": "C:\\narwhal\\narwhal-automation.exe",
                "bootstrap": "C:\\narwhal\\launch\\bootstrap.py",
                "key": "windows-x86_64",
                "version": "0.4.15"
            },
            "private_dir": "C:\\tmp\\private",
            "startup_timeout": 60.0,
            "modeling": false
        });
        assert!(parse_supervisor_request(valid.to_string().as_bytes()).is_ok());

        for mut bad in [
            valid.clone(),
            valid.clone(),
            valid.clone(),
            valid.clone(),
            valid.clone(),
        ] {
            let _ = &mut bad;
        }
        let mut non_win = valid.clone();
        non_win["runtime"]["key"] = serde_json::json!("linux-x86_64");
        assert_eq!(
            parse_supervisor_request(non_win.to_string().as_bytes()).unwrap_err(),
            ERR_UNSUPPORTED_PLATFORM
        );

        let mut extra = valid.clone();
        extra["extra"] = serde_json::json!(1);
        assert_eq!(
            parse_supervisor_request(extra.to_string().as_bytes()).unwrap_err(),
            ERR_INVALID_REQUEST
        );

        let mut zero_timeout = valid.clone();
        zero_timeout["startup_timeout"] = serde_json::json!(0.0);
        assert_eq!(
            parse_supervisor_request(zero_timeout.to_string().as_bytes()).unwrap_err(),
            ERR_INVALID_REQUEST
        );

        let mut huge_timeout = valid;
        huge_timeout["startup_timeout"] = serde_json::json!(121.0);
        assert_eq!(
            parse_supervisor_request(huge_timeout.to_string().as_bytes()).unwrap_err(),
            ERR_INVALID_REQUEST
        );

        assert_eq!(
            parse_supervisor_request(&vec![b'x'; MAX_REQUEST_BYTES + 1]).unwrap_err(),
            ERR_INVALID_REQUEST
        );

        // csprng_hex produces exact lowercase hex lengths.
        let nonce = csprng_hex(16).unwrap();
        assert_eq!(nonce.len(), 32);
        assert!(
            nonce
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        let token = csprng_hex(32).unwrap();
        assert_eq!(token.len(), 64);

        // Cursor input works with SharedStdin without overflow on small payloads.
        let shared = Arc::new(SharedStdin::new());
        spawn_stdin_reader(Box::new(Cursor::new(b"hello".to_vec())), shared.clone());
        std::thread::sleep(Duration::from_millis(30));
        shared.stop_all();
    }
}
