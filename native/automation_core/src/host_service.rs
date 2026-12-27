//! OURS: application-side automation channel servicing, driven by the host-core
//! native pump instead of a Python `bpy.app.timers` callback (blocker A7).
//!
//! This owns the two inherited launcher descriptors (the private bridge stream and
//! the close-only lifetime stream) and everything about the channel: non-blocking
//! I/O budgets, EOF detection, newline framing, frame bounds, the pending-data
//! expiry, the readiness handshake, strict envelope validation, replay protection
//! and reply encoding. It replaced the retired `MainThreadBridge.pump`/`_dispatch`
//! and the retired Python timer pump (`_Host.pump`, removed by the A7 flip), with
//! the same constants and the same static error codes.
//!
//! The one thing it does NOT do is execute the read: the readers walk the Python
//! document model until the native document service (A1/A2) exists, so an admitted
//! request is handed to ONE execution callback on the main thread. Design and site
//! map: `docs/NATIVE_AUTOMATION_SERVICING.md`.
//!
//! Unix only. Other platforms refuse by name (`platform_not_qualified`).

use std::time::{Duration, Instant};

pub const MAX_FRAME: usize = 65_536;
/// OURS: one reply may be larger than one request frame. The capability manifest of the
/// full modeling tool set is ~90 KB, so replies get their own bound (requests keep 64 KiB).
pub const MAX_REPLY_FRAME: usize = 262_144;
pub const RECV_BUDGET: usize = 4096;
pub const SEND_BUDGET: usize = 4096;
pub const PENDING_TIMEOUT: Duration = Duration::from_secs(5);
pub const READY_TIMEOUT: Duration = Duration::from_secs(120);
pub const READY_PREFIX: &str = "narwhal-automation-ready-v1 ";
pub const REVOKED: &str = "narwhal automation: document_changed_relaunch_session";
pub const CLOSED: &str = "narwhal automation: read_session_closed_relaunch_session";
const MAX_TOOLS: usize = 64;
const MAX_TOOL_NAME: usize = 64;
const MAX_ERROR_CODE: usize = 64;

/// Execution callback: `(userdata, tool, tool_len, args, args_len, out, out_cap,
/// out_len) -> status`. Status 0 = result JSON in `out`, 1 = error code in `out`,
/// 2 = revoked, anything else = close the channel.
pub type ExecuteFn = unsafe extern "C" fn(
    usize,
    *const u8,
    usize,
    *const u8,
    usize,
    *mut u8,
    usize,
    *mut usize,
) -> i32;

/// What the execution callback did with one admitted request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The result object's JSON text (ASCII, a JSON object).
    Result(Vec<u8>),
    /// A static error code the host may disclose.
    Error(String),
    /// Not yet (#1262): keep the request, take no other one, and ask again next tick.
    Pending,
    /// The application document/session identity changed: revoke the session.
    Revoked,
    /// The callback failed in a way that must close the channel.
    Failed,
}

/// Non-blocking byte stream with an EOF probe; the real implementation is a Unix
/// socket descriptor, tests may substitute their own.
pub trait Channel {
    /// `Ok(None)` means would-block; `Ok(Some(0))` means EOF.
    fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<Option<usize>>;
    /// `Ok(None)` means would-block.
    fn send(&mut self, buf: &[u8]) -> std::io::Result<Option<usize>>;
    /// True only when the peer's EOF is visible without consuming data.
    fn eof(&mut self) -> std::io::Result<bool>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    Open,
    /// Closed during the readiness phase (deadline, EOF, send failure).
    BeforeReady,
    /// Closed while serving (EOF, bound, invalid envelope, failure).
    Serving,
    /// Revoked because the application identity changed.
    Revoked,
}

/// An admitted request that the callback answered with [`Outcome::Pending`].
struct Parked {
    seq: u64,
    tool: String,
    arguments: Vec<u8>,
    since: Instant,
}

pub struct Service<C: Channel> {
    parked: Option<Parked>,
    channel: C,
    session: String,
    tools: Vec<String>,
    last_seq: u64,
    input: Vec<u8>,
    output: Vec<u8>,
    ready: Vec<u8>,
    ready_deadline: Instant,
    pending_since: Option<Instant>,
    state: Closed,
}

pub fn valid_session(session: &str) -> bool {
    session.len() == 32
        && session
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_TOOL_NAME
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'_')
}

fn valid_error_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= MAX_ERROR_CODE
        && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Parse a newline-separated tool allowlist; refuses empty, duplicate or malformed names.
pub fn parse_tools(text: &str) -> Option<Vec<String>> {
    let mut tools: Vec<String> = Vec::new();
    for name in text.split('\n') {
        if !valid_tool_name(name) || tools.iter().any(|t| t == name) {
            return None;
        }
        tools.push(name.to_owned());
    }
    (!tools.is_empty() && tools.len() <= MAX_TOOLS).then_some(tools)
}

impl<C: Channel> Service<C> {
    pub fn new(channel: C, session: &str, tools: Vec<String>, now: Instant) -> Option<Self> {
        if !valid_session(session) || tools.is_empty() {
            return None;
        }
        let mut ready = READY_PREFIX.as_bytes().to_vec();
        ready.extend_from_slice(session.as_bytes());
        ready.push(b'\n');
        Some(Self {
            channel,
            session: session.to_owned(),
            tools,
            last_seq: 0,
            input: Vec::new(),
            output: Vec::new(),
            ready,
            ready_deadline: now + READY_TIMEOUT,
            parked: None,
            pending_since: None,
            state: Closed::Open,
        })
    }

    pub fn state(&self) -> Closed {
        self.state
    }

    pub fn closed(&self) -> bool {
        self.state != Closed::Open
    }

    fn close(&mut self, why: Closed) {
        if self.state == Closed::Open {
            self.state = why;
            self.input.clear();
            self.output.clear();
            self.ready.clear();
            self.parked = None;
            self.pending_since = None;
        }
    }

    /// One service step. `ui_ready` reports whether the normal UI has signalled
    /// readiness; `execute(tool, arguments_json)` runs one admitted request.
    pub fn tick(
        &mut self,
        now: Instant,
        ui_ready: bool,
        execute: &mut dyn FnMut(&str, &[u8]) -> Outcome,
    ) {
        if self.closed() {
            return;
        }
        if let Err(why) = self.step(now, ui_ready, execute) {
            self.close(why);
        }
    }

    fn step(
        &mut self,
        now: Instant,
        ui_ready: bool,
        execute: &mut dyn FnMut(&str, &[u8]) -> Outcome,
    ) -> Result<(), Closed> {
        use Closed::{BeforeReady, Serving};
        if !self.ready.is_empty() {
            if now >= self.ready_deadline {
                return Err(BeforeReady);
            }
            // Never announce a usable host before the normal UI signalled readiness.
            if !ui_ready {
                return match self.channel.eof() {
                    Ok(false) => Ok(()),
                    _ => Err(BeforeReady),
                };
            }
            return match self.channel.send(&self.ready) {
                Ok(None) => Ok(()),
                Ok(Some(0)) | Err(_) => Err(BeforeReady),
                Ok(Some(sent)) => {
                    self.ready.drain(..sent.min(self.ready.len()));
                    Ok(())
                }
            };
        }
        if self
            .pending_since
            .is_some_and(|since| now.duration_since(since) >= PENDING_TIMEOUT)
        {
            return Err(Serving);
        }
        if self.channel.eof().map_err(|_| Serving)? {
            return Err(Serving);
        }
        // Reserve two one-byte probes within the receive budget and bound pipelined
        // input as a whole rather than keeping an unbounded frame queue.
        let capacity = (RECV_BUDGET - 2).min(MAX_FRAME - self.input.len());
        if capacity > 0 {
            let mut chunk = vec![0u8; capacity];
            match self.channel.recv(&mut chunk).map_err(|_| Serving)? {
                None => {}
                Some(0) => return Err(Serving),
                Some(n) => {
                    self.input.extend_from_slice(&chunk[..n.min(capacity)]);
                    self.pending_since.get_or_insert(now);
                }
            }
        }
        if self.channel.eof().map_err(|_| Serving)? {
            return Err(Serving);
        }
        let newline = self.input.iter().position(|&b| b == b'\n');
        if self.input.len() >= MAX_FRAME && newline.is_none() {
            return Err(Serving);
        }
        if let Some(parked) = self.parked.take() {
            // OURS: no answer may take longer than a frame of input may.
            if now.duration_since(parked.since) >= PENDING_TIMEOUT {
                return Err(Serving);
            }
            self.run(parked, execute)?;
            // Input that came meanwhile has not been looked at: its time starts here.
            self.pending_since = self.pending_since.map(|_| now);
        }
        // Never dispatch another request while any previous reply is pending.
        else if self.output.is_empty()
            && let Some(end) = newline
        {
            let frame: Vec<u8> = self.input.drain(..=end).collect();
            self.dispatch(&frame[..end], now, execute)?;
        }
        if self
            .pending_since
            .is_some_and(|since| now.duration_since(since) >= PENDING_TIMEOUT)
        {
            return Err(Serving);
        }
        if !self.output.is_empty() {
            let budget = self.output.len().min(SEND_BUDGET);
            match self
                .channel
                .send(&self.output[..budget])
                .map_err(|_| Serving)?
            {
                None => {}
                Some(0) => return Err(Serving),
                Some(sent) => {
                    self.output.drain(..sent.min(budget));
                }
            }
        }
        if self.input.is_empty() && self.output.is_empty() {
            self.pending_since = None;
        }
        Ok(())
    }

    /// Invalid envelopes, authentication failures and replays close silently.
    fn dispatch(
        &mut self,
        frame: &[u8],
        now: Instant,
        execute: &mut dyn FnMut(&str, &[u8]) -> Outcome,
    ) -> Result<(), Closed> {
        let fail = Closed::Serving;
        let text = std::str::from_utf8(frame).map_err(|_| fail)?;
        let request = crate::json::strict_json(text).map_err(|_| fail)?;
        let object = request.as_object().ok_or(fail)?;
        if object.len() != 4 {
            return Err(fail);
        }
        let session = object.get("session").and_then(|v| v.as_str()).ok_or(fail)?;
        if !valid_session(session) || !constant_time_eq(session.as_bytes(), self.session.as_bytes())
        {
            return Err(fail);
        }
        // Integers only (never 1.0 or true), strictly increasing.
        let seq = object.get("seq").and_then(|v| v.as_u64()).ok_or(fail)?;
        if seq <= self.last_seq {
            return Err(fail);
        }
        let tool = object.get("tool").and_then(|v| v.as_str()).ok_or(fail)?;
        if !self.tools.iter().any(|t| t == tool) {
            return Err(fail);
        }
        let arguments = object.get("arguments").ok_or(fail)?;
        if !arguments.is_object() {
            return Err(fail);
        }
        let arguments = serde_json::to_vec(arguments).map_err(|_| fail)?;
        self.last_seq = seq;
        let request = Parked {
            seq,
            tool: tool.to_owned(),
            arguments,
            since: now,
        };
        self.run(request, execute)
    }

    /// Asks the callback for the answer to an admitted request.
    fn run(
        &mut self,
        request: Parked,
        execute: &mut dyn FnMut(&str, &[u8]) -> Outcome,
    ) -> Result<(), Closed> {
        let fail = Closed::Serving;
        let seq = request.seq;
        let reply = match execute(&request.tool, &request.arguments) {
            Outcome::Pending => {
                self.parked = Some(request);
                return Ok(());
            }
            Outcome::Revoked => return Err(Closed::Revoked),
            Outcome::Failed => return Err(fail),
            Outcome::Result(result) => {
                let well_formed = result.is_ascii()
                    && result.first() == Some(&b'{')
                    && result.last() == Some(&b'}');
                if well_formed {
                    self.envelope(seq, "result", &result)
                } else {
                    self.error(seq, "read_failed")
                }
            }
            Outcome::Error(code) if code == "result_too_large" => return Err(fail),
            Outcome::Error(code) if valid_error_code(&code) => self.error(seq, &code),
            Outcome::Error(_) => self.error(seq, "read_failed"),
        };
        // A reply that cannot fit one frame closes, exactly like `result_too_large`.
        if reply.len() > MAX_REPLY_FRAME {
            return Err(fail);
        }
        self.output = reply;
        Ok(())
    }

    fn envelope(&self, seq: u64, key: &str, value: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "{{\"session\":\"{}\",\"seq\":{seq},\"{key}\":",
            self.session
        )
        .into_bytes();
        out.extend_from_slice(value);
        out.extend_from_slice(b"}\n");
        out
    }

    fn error(&self, seq: u64, code: &str) -> Vec<u8> {
        self.envelope(seq, "error", format!("\"{code}\"").as_bytes())
    }
}

#[cfg(unix)]
pub mod unix {
    //! Descriptor ownership, the C ABI and the host-core pump registration.
    use super::{Channel, Closed, ExecuteFn, Outcome, Service, parse_tools, valid_session};
    use std::collections::HashMap;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Instant;

    /// An owned descriptor; `None` after close, so every later call fails closed.
    pub struct Socket(pub Option<OwnedFd>);
    impl Socket {
        fn fd(&self) -> std::io::Result<RawFd> {
            self.0
                .as_ref()
                .map(|fd| fd.as_raw_fd())
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotConnected))
        }
    }

    fn io_result(n: isize) -> std::io::Result<Option<usize>> {
        if n >= 0 {
            return Ok(Some(n as usize));
        }
        let error = std::io::Error::last_os_error();
        match error.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted => Ok(None),
            _ => Err(error),
        }
    }

    impl Channel for Socket {
        fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
            let n = unsafe {
                libc::recv(
                    self.fd()?,
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    libc::MSG_DONTWAIT,
                )
            };
            io_result(n)
        }
        fn send(&mut self, buf: &[u8]) -> std::io::Result<Option<usize>> {
            let n = unsafe {
                libc::send(
                    self.fd()?,
                    buf.as_ptr().cast(),
                    buf.len(),
                    libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
                )
            };
            io_result(n)
        }
        fn eof(&mut self) -> std::io::Result<bool> {
            // A bounded peek notices cancellation before dispatch when EOF is visible.
            let mut byte = 0u8;
            let n = unsafe {
                libc::recv(
                    self.fd()?,
                    (&mut byte as *mut u8).cast(),
                    1,
                    libc::MSG_PEEK | libc::MSG_DONTWAIT,
                )
            };
            Ok(io_result(n)? == Some(0))
        }
    }

    fn sockopt(fd: RawFd, name: libc::c_int) -> Option<libc::c_int> {
        let mut value: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        let status = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                name,
                (&mut value as *mut libc::c_int).cast(),
                &mut len,
            )
        };
        (status == 0 && len as usize == std::mem::size_of::<libc::c_int>()).then_some(value)
    }

    /// A connected, non-listening `AF_UNIX` `SOCK_STREAM` descriptor (never stdio).
    pub fn validate_descriptor(fd: RawFd) -> bool {
        if fd < 3 {
            return false;
        }
        let mut addr: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        let named = unsafe {
            libc::getsockname(
                fd,
                (&mut addr as *mut libc::sockaddr_storage).cast(),
                &mut len,
            )
        };
        if named != 0 || addr.ss_family as libc::c_int != libc::AF_UNIX {
            return false;
        }
        // SO_ACCEPTCONN reads 0 on a connected stream and nonzero on a listener.
        // Some platforms answer EINVAL for connected sockets instead of 0, so an
        // unreadable value is not listening; only a read nonzero value refuses.
        if sockopt(fd, libc::SO_TYPE) != Some(libc::SOCK_STREAM)
            || sockopt(fd, libc::SO_ACCEPTCONN).is_some_and(|listening| listening != 0)
        {
            return false;
        }
        let mut peer: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        let mut peer_len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        let connected = unsafe {
            libc::getpeername(
                fd,
                (&mut peer as *mut libc::sockaddr_storage).cast(),
                &mut peer_len,
            )
        };
        if connected != 0 {
            return false;
        }
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        flags >= 0 && unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } == 0
    }

    /// Mirrors `NhEvent` in `native/host_core/include/host_core.h` (32 bytes).
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    pub struct NhEvent {
        pub version: u32,
        pub size: u32,
        pub object_slot: u32,
        pub object_generation: u32,
        pub kind: u32,
        pub reserved: u32,
        pub payload: u64,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct NhCallbackHandle {
        pub slot: u32,
        pub generation: u32,
    }
    pub type NhCallback = unsafe extern "C" fn(usize, NhEvent);
    pub type RegisterFn =
        unsafe extern "C" fn(Option<NhCallback>, usize, *mut NhCallbackHandle) -> i32;
    pub type UnregisterFn = unsafe extern "C" fn(NhCallbackHandle) -> i32;
    pub const NH_OK: i32 = 0;
    pub const NH_STALE: i32 = 4;
    pub const NH_BUSY: i32 = 5;
    pub const NH_CLOSED: i32 = 7;
    /// OURS: the pilot's scalar main-loop tick (`WM_narwhal_host_core_tick`).
    pub const TICK_KIND: u32 = 1;

    pub const REFUSED_ARGUMENTS: i64 = -1;
    pub const REFUSED_DESCRIPTOR: i64 = -2;
    pub const REFUSED_HOST_PUMP_UNAVAILABLE: i64 = -3;
    pub const REFUSED_HOST_REGISTRATION: i64 = -4;

    pub const OUTPUT_CAPACITY: usize = super::MAX_FRAME;

    struct Entry {
        service: Service<Socket>,
        lifetime: Option<OwnedFd>,
        execute: ExecuteFn,
        userdata: usize,
        reported: bool,
    }
    struct Registered {
        entry: Arc<Mutex<Entry>>,
        callback: NhCallbackHandle,
        unregister: UnregisterFn,
    }
    #[derive(Default)]
    struct Registry {
        next: u64,
        items: HashMap<u64, Registered>,
    }
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    fn registry() -> std::sync::MutexGuard<'static, Registry> {
        REGISTRY
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    fn ui_ready() -> bool {
        std::env::var_os("NARWHAL3D_UI_READY").is_some_and(|v| v == "1")
    }

    fn run_execute(entry_execute: ExecuteFn, userdata: usize, tool: &str, args: &[u8]) -> Outcome {
        let mut out = vec![0u8; OUTPUT_CAPACITY];
        let mut len = 0usize;
        let status = unsafe {
            entry_execute(
                userdata,
                tool.as_ptr(),
                tool.len(),
                args.as_ptr(),
                args.len(),
                out.as_mut_ptr(),
                out.len(),
                &mut len,
            )
        };
        if len > out.len() {
            return Outcome::Failed;
        }
        out.truncate(len);
        match status {
            0 => Outcome::Result(out),
            1 => match String::from_utf8(out) {
                Ok(code) => Outcome::Error(code),
                Err(_) => Outcome::Error("read_failed".into()),
            },
            2 => Outcome::Revoked,
            _ => Outcome::Failed,
        }
    }

    impl Entry {
        fn tick(&mut self, now: Instant) {
            let (execute, userdata) = (self.execute, self.userdata);
            self.service.tick(now, ui_ready(), &mut |tool, args| {
                run_execute(execute, userdata, tool, args)
            });
            self.finish();
        }
        /// Close both descriptors once; the lifetime EOF revokes the launcher.
        fn finish(&mut self) {
            let state = self.service.state();
            if state == Closed::Open || self.reported {
                return;
            }
            self.reported = true;
            self.lifetime = None; // EOF only: revoke MCP, never request app shutdown.
            self.service.channel.0 = None;
            match state {
                Closed::Revoked => eprintln!("{}", super::REVOKED),
                Closed::Serving => eprintln!("{}", super::CLOSED),
                _ => {}
            }
        }
    }

    /// The host-core callback. Ignores every event but the pilot tick. Runs under
    /// the session's in-flight fence; never calls back into the host session.
    /// Exported so a process without a window main loop (a background test) can
    /// deliver the same tick; an unknown `userdata` is a no-op.
    #[unsafe(no_mangle)]
    pub extern "C" fn narwhal_automation_host_tick(userdata: usize, event: NhEvent) {
        if event.kind != TICK_KIND {
            return;
        }
        let _ = std::panic::catch_unwind(|| {
            let entry = registry()
                .items
                .get(&(userdata as u64))
                .map(|r| r.entry.clone());
            if let Some(entry) = entry
                && let Ok(mut entry) = entry.try_lock()
            {
                entry.tick(Instant::now());
            }
        });
    }

    /// Attach with explicit host entry points (the exported ABI resolves them from
    /// the running host; tests substitute their own).
    ///
    /// # Safety
    /// `session`/`tools` must be readable for their lengths. When both
    /// descriptors are distinct and >= 3, ownership of both transfers to Rust
    /// whatever the outcome (refusals close them); otherwise neither is touched.
    /// Callers pass duplicates and close their own copies.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn attach_with(
        endpoint: RawFd,
        lifetime: RawFd,
        session: &str,
        tools: &str,
        execute: Option<ExecuteFn>,
        userdata: usize,
        register: Option<RegisterFn>,
        unregister: Option<UnregisterFn>,
    ) -> i64 {
        // Never stdio, never one descriptor twice. Otherwise ownership of both
        // transfers here, whatever the outcome, so the caller passes duplicates.
        if endpoint < 3 || lifetime < 3 || endpoint == lifetime {
            return REFUSED_DESCRIPTOR;
        }
        let (endpoint_ok, lifetime_ok) =
            (validate_descriptor(endpoint), validate_descriptor(lifetime));
        let endpoint = unsafe { OwnedFd::from_raw_fd(endpoint) };
        let lifetime = unsafe { OwnedFd::from_raw_fd(lifetime) };
        let Some(execute) = execute else {
            return REFUSED_ARGUMENTS;
        };
        let Some(tools) = parse_tools(tools) else {
            return REFUSED_ARGUMENTS;
        };
        if !valid_session(session) {
            return REFUSED_ARGUMENTS;
        }
        let (Some(register), Some(unregister)) = (register, unregister) else {
            return REFUSED_HOST_PUMP_UNAVAILABLE;
        };
        if !endpoint_ok || !lifetime_ok {
            return REFUSED_DESCRIPTOR;
        }
        let Some(service) = Service::new(Socket(Some(endpoint)), session, tools, Instant::now())
        else {
            return REFUSED_ARGUMENTS;
        };
        let entry = Arc::new(Mutex::new(Entry {
            service,
            lifetime: Some(lifetime),
            execute,
            userdata,
            reported: false,
        }));
        let id = {
            let mut reg = registry();
            reg.next += 1;
            reg.next
        };
        // Insert before registering: the first tick may arrive at any later pump.
        let mut handle = NhCallbackHandle::default();
        registry().items.insert(
            id,
            Registered {
                entry,
                callback: handle,
                unregister,
            },
        );
        let status =
            unsafe { register(Some(narwhal_automation_host_tick), id as usize, &mut handle) };
        if status != NH_OK || handle.slot == 0 {
            registry().items.remove(&id);
            return REFUSED_HOST_REGISTRATION;
        }
        if let Some(r) = registry().items.get_mut(&id) {
            r.callback = handle;
        }
        id as i64
    }

    /// 0 = detached and freed; `NH_BUSY` = a callback is running, nothing freed.
    pub fn detach(handle: u64) -> i32 {
        let Some((callback, unregister)) = registry()
            .items
            .get(&handle)
            .map(|r| (r.callback, r.unregister))
        else {
            return NH_STALE;
        };
        let status = unsafe { unregister(callback) };
        // STALE/CLOSED: the host session is gone, so no callback can start again.
        if status == NH_BUSY {
            return NH_BUSY;
        }
        if let Some(r) = registry().items.remove(&handle) {
            let mut entry = r.entry.lock().unwrap_or_else(|p| p.into_inner());
            entry.service.close(Closed::Serving);
            entry.reported = true;
            entry.lifetime = None;
            entry.service.channel.0 = None;
        }
        NH_OK
    }

    /// 1 when the channel is closed (or the handle is unknown), else 0.
    pub fn closed(handle: u64) -> i32 {
        let entry = registry().items.get(&handle).map(|r| r.entry.clone());
        match entry {
            Some(entry) => match entry.try_lock() {
                Ok(entry) => i32::from(entry.service.closed()),
                Err(_) => 0,
            },
            None => 1,
        }
    }

    pub fn resolve_host() -> (Option<RegisterFn>, Option<UnregisterFn>) {
        unsafe {
            let register = libc::dlsym(
                libc::RTLD_DEFAULT,
                c"narwhal_host_core_service_register".as_ptr(),
            );
            let unregister = libc::dlsym(
                libc::RTLD_DEFAULT,
                c"narwhal_host_core_service_unregister".as_ptr(),
            );
            if register.is_null() || unregister.is_null() {
                return (None, None);
            }
            (
                Some(std::mem::transmute::<*mut libc::c_void, RegisterFn>(
                    register,
                )),
                Some(std::mem::transmute::<*mut libc::c_void, UnregisterFn>(
                    unregister,
                )),
            )
        }
    }
}

/// Native-pump automation servicing ABI revision.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_automation_host_abi() -> u32 {
    1
}

/// Attach the inherited channel to the host-core native pump. Returns a positive
/// handle, or a negative refusal: -1 arguments, -2 descriptor, -3 the running host
/// has no native pump (`host_pump_unavailable`), -4 the host refused registration,
/// -5 platform not qualified. Main thread only (the host export enforces it).
///
/// # Safety
/// `session`/`tools` must be readable for `session_len`/`tools_len` bytes. For
/// distinct descriptors >= 3, Rust owns and closes both whatever the outcome.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_automation_host_attach(
    endpoint: i32,
    lifetime: i32,
    session: *const u8,
    session_len: usize,
    tools: *const u8,
    tools_len: usize,
    execute: Option<ExecuteFn>,
    userdata: usize,
) -> i64 {
    #[cfg(unix)]
    {
        if session.is_null() || tools.is_null() || session_len > 64 || tools_len > 4096 {
            // Same ownership rule as every other refusal: distinct descriptors close.
            unsafe { unix::attach_with(endpoint, lifetime, "", "", None, 0, None, None) };
            return unix::REFUSED_ARGUMENTS;
        }
        std::panic::catch_unwind(|| {
            let session = unsafe { std::slice::from_raw_parts(session, session_len) };
            let tools = unsafe { std::slice::from_raw_parts(tools, tools_len) };
            let (session, tools) = (
                std::str::from_utf8(session).unwrap_or(""),
                std::str::from_utf8(tools).unwrap_or(""),
            );
            let (register, unregister) = unix::resolve_host();
            unsafe {
                unix::attach_with(
                    endpoint, lifetime, session, tools, execute, userdata, register, unregister,
                )
            }
        })
        .unwrap_or(unix::REFUSED_ARGUMENTS)
    }
    #[cfg(not(unix))]
    {
        let _ = (
            endpoint,
            lifetime,
            session,
            session_len,
            tools,
            tools_len,
            execute,
            userdata,
        );
        -5
    }
}

/// 0 detached; 5 (`NH_BUSY`) a callback is running and nothing was freed; 4 unknown.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_automation_host_detach(handle: i64) -> i32 {
    #[cfg(unix)]
    {
        if handle <= 0 {
            return unix::NH_STALE;
        }
        std::panic::catch_unwind(|| unix::detach(handle as u64)).unwrap_or(6)
    }
    #[cfg(not(unix))]
    {
        let _ = handle;
        4
    }
}

/// 1 when the channel is closed or the handle is unknown, else 0.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_automation_host_closed(handle: i64) -> i32 {
    #[cfg(unix)]
    {
        if handle <= 0 {
            return 1;
        }
        std::panic::catch_unwind(|| unix::closed(handle as u64)).unwrap_or(1)
    }
    #[cfg(not(unix))]
    {
        let _ = handle;
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    const S: &str = "0123456789abcdef0123456789abcdef";

    #[derive(Default)]
    struct Fake {
        incoming: VecDeque<u8>,
        sent: Vec<u8>,
        eof: bool,
        send_blocked: bool,
    }
    impl Channel for Fake {
        fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
            if self.incoming.is_empty() {
                return Ok(if self.eof { Some(0) } else { None });
            }
            let n = buf.len().min(self.incoming.len());
            for slot in buf.iter_mut().take(n) {
                *slot = self.incoming.pop_front().unwrap();
            }
            Ok(Some(n))
        }
        fn send(&mut self, buf: &[u8]) -> std::io::Result<Option<usize>> {
            if self.send_blocked {
                return Ok(None);
            }
            self.sent.extend_from_slice(buf);
            Ok(Some(buf.len()))
        }
        fn eof(&mut self) -> std::io::Result<bool> {
            Ok(self.eof && self.incoming.is_empty())
        }
    }

    fn tools() -> Vec<String> {
        parse_tools("narwhal.layers\nnarwhal.objects").unwrap()
    }

    /// A service past the readiness handshake.
    fn serving(t0: Instant) -> Service<Fake> {
        let mut s = Service::new(Fake::default(), S, tools(), t0).unwrap();
        s.tick(t0, true, &mut |_, _| panic!("no request yet"));
        let ready = format!("{READY_PREFIX}{S}\n");
        assert_eq!(s.channel.sent, ready.as_bytes());
        s.channel.sent.clear();
        s
    }

    fn feed(s: &mut Service<Fake>, line: &str) {
        s.channel.incoming.extend(line.as_bytes());
    }

    fn echo(tool: &str, args: &[u8]) -> Outcome {
        let mut out = format!("{{\"tool\":\"{tool}\",\"args\":").into_bytes();
        out.extend_from_slice(args);
        out.push(b'}');
        Outcome::Result(out)
    }

    #[test]
    fn readiness_waits_for_ui_and_expires() {
        let t0 = Instant::now();
        let mut s = Service::new(Fake::default(), S, tools(), t0).unwrap();
        s.tick(t0, false, &mut |_, _| unreachable!());
        assert!(
            s.channel.sent.is_empty(),
            "never announce before the UI is ready"
        );
        assert!(!s.closed());
        s.tick(t0 + READY_TIMEOUT, false, &mut |_, _| unreachable!());
        assert_eq!(s.state(), Closed::BeforeReady);

        let mut s = Service::new(Fake::default(), S, tools(), t0).unwrap();
        s.channel.eof = true;
        s.tick(t0, false, &mut |_, _| unreachable!());
        assert_eq!(s.state(), Closed::BeforeReady, "EOF while waiting closes");

        let mut s = Service::new(Fake::default(), S, tools(), t0).unwrap();
        s.channel.send_blocked = true;
        s.tick(t0, true, &mut |_, _| unreachable!());
        assert!(s.channel.sent.is_empty() && !s.closed());
        s.channel.send_blocked = false;
        s.tick(t0, true, &mut |_, _| unreachable!());
        assert_eq!(s.channel.sent, format!("{READY_PREFIX}{S}\n").as_bytes());
        // A request sent while still announcing waits for the next tick.
        assert!(Service::new(Fake::default(), "XYZ", tools(), t0).is_none());
    }

    #[test]
    fn admitted_request_is_executed_and_encoded_exactly() {
        let t0 = Instant::now();
        let mut s = serving(t0);
        feed(
            &mut s,
            &format!(
                "{{\"session\":\"{S}\",\"seq\":7,\"tool\":\"narwhal.objects\",\"arguments\":{{\"limit\":3}}}}\n"
            ),
        );
        let mut calls = Vec::new();
        s.tick(t0, true, &mut |tool, args| {
            calls.push((tool.to_owned(), args.to_vec()));
            echo(tool, args)
        });
        assert_eq!(
            calls,
            vec![("narwhal.objects".to_owned(), b"{\"limit\":3}".to_vec())]
        );
        assert_eq!(
            String::from_utf8(s.channel.sent.clone()).unwrap(),
            format!(
                "{{\"session\":\"{S}\",\"seq\":7,\"result\":{{\"tool\":\"narwhal.objects\",\"args\":{{\"limit\":3}}}}}}\n"
            )
        );
        assert!(!s.closed());
        assert!(s.pending_since.is_none(), "drained session is idle");
    }

    #[test]
    fn errors_are_static_codes() {
        let t0 = Instant::now();
        let cases: [(Outcome, Option<&str>); 5] = [
            (
                Outcome::Error("object_not_found".into()),
                Some("\"error\":\"object_not_found\""),
            ),
            (
                Outcome::Error("Bad Code!".into()),
                Some("\"error\":\"read_failed\""),
            ),
            (
                Outcome::Result(b"[1]".to_vec()),
                Some("\"error\":\"read_failed\""),
            ),
            (
                Outcome::Result("{\"x\":\"\u{e9}\"}".as_bytes().to_vec()),
                Some("\"error\":\"read_failed\""),
            ),
            (Outcome::Error("result_too_large".into()), None),
        ];
        for (outcome, expected) in cases {
            let mut s = serving(t0);
            feed(
                &mut s,
                &format!(
                    "{{\"session\":\"{S}\",\"seq\":1,\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}\n"
                ),
            );
            let mut once = Some(outcome);
            s.tick(t0, true, &mut |_, _| once.take().unwrap());
            match expected {
                Some(fragment) => {
                    let sent = String::from_utf8(s.channel.sent.clone()).unwrap();
                    assert_eq!(
                        sent,
                        format!("{{\"session\":\"{S}\",\"seq\":1,{fragment}}}\n")
                    );
                    assert!(!s.closed());
                }
                None => assert_eq!(s.state(), Closed::Serving),
            }
        }
        let mut s = serving(t0);
        feed(
            &mut s,
            &format!(
                "{{\"session\":\"{S}\",\"seq\":1,\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}\n"
            ),
        );
        s.tick(t0, true, &mut |_, _| Outcome::Revoked);
        assert_eq!(s.state(), Closed::Revoked);
        assert!(s.channel.sent.is_empty());
        let mut s = serving(t0);
        feed(
            &mut s,
            &format!(
                "{{\"session\":\"{S}\",\"seq\":1,\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}\n"
            ),
        );
        s.tick(t0, true, &mut |_, _| Outcome::Failed);
        assert_eq!(s.state(), Closed::Serving);
        // A result that cannot fit one frame closes rather than truncating.
        let mut s = serving(t0);
        feed(
            &mut s,
            &format!(
                "{{\"session\":\"{S}\",\"seq\":1,\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}\n"
            ),
        );
        s.tick(t0, true, &mut |_, _| {
            let mut big = b"{\"x\":\"".to_vec();
            big.resize(MAX_REPLY_FRAME, b'a');
            big.extend_from_slice(b"\"}");
            Outcome::Result(big)
        });
        assert_eq!(s.state(), Closed::Serving);
        assert!(s.channel.sent.is_empty());
    }

    /// #1262: a request that is answered with `Pending` is asked again every tick, before
    /// any other request, and for no longer than a frame of input may take.
    #[test]
    fn a_pending_request_is_asked_again_and_bounded() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let request = |seq: u64, tool: &str| {
            format!(
                "{{\"session\":\"{S}\",\"seq\":{seq},\"tool\":\"{tool}\",\"arguments\":{{}}}}\n"
            )
        };
        let mut s = serving(t0);
        feed(&mut s, &request(1, "narwhal.layers"));
        let mut asked = 0;
        for ms in 0..10 {
            s.tick(at(ms), true, &mut |tool, args| {
                assert_eq!((tool, args), ("narwhal.layers", &b"{}"[..]));
                asked += 1;
                Outcome::Pending
            });
        }
        assert_eq!(asked, 10);
        // A second request waits its turn, however long the first one takes.
        feed(&mut s, &request(2, "narwhal.objects"));
        s.tick(at(20), true, &mut |tool, _| {
            assert_eq!(tool, "narwhal.layers");
            Outcome::Pending
        });
        assert!(s.channel.sent.is_empty() && !s.closed());
        s.tick(at(4990), true, &mut |tool, args| echo(tool, args));
        let sent = String::from_utf8(std::mem::take(&mut s.channel.sent)).unwrap();
        assert!(sent.contains("\"seq\":1,"), "{sent}");
        s.tick(at(6000), true, &mut |tool, args| echo(tool, args));
        let sent = String::from_utf8(std::mem::take(&mut s.channel.sent)).unwrap();
        assert!(
            sent.contains("\"seq\":2,") && sent.contains("narwhal.objects"),
            "{sent}"
        );

        let mut s = serving(t0);
        feed(&mut s, &request(1, "narwhal.layers"));
        s.tick(t0, true, &mut |_, _| Outcome::Pending);
        s.tick(t0 + PENDING_TIMEOUT, true, &mut |_, _| unreachable!());
        assert_eq!(s.state(), Closed::Serving);
        assert!(s.channel.sent.is_empty());
    }

    #[test]
    fn invalid_envelopes_close_silently_without_executing() {
        let t0 = Instant::now();
        let other = "ffffffffffffffffffffffffffffffff";
        let bad = [
            format!(
                "{{\"session\":\"{other}\",\"seq\":1,\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}"
            ),
            format!(
                "{{\"session\":\"{S}\",\"seq\":0,\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}"
            ),
            format!(
                "{{\"session\":\"{S}\",\"seq\":1.0,\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}"
            ),
            format!(
                "{{\"session\":\"{S}\",\"seq\":true,\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}"
            ),
            format!(
                "{{\"session\":\"{S}\",\"seq\":-1,\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}"
            ),
            format!(
                "{{\"session\":\"{S}\",\"seq\":1,\"tool\":\"narwhal.delete\",\"arguments\":{{}}}}"
            ),
            format!(
                "{{\"session\":\"{S}\",\"seq\":1,\"tool\":\"narwhal.layers\",\"arguments\":[]}}"
            ),
            format!(
                "{{\"session\":\"{S}\",\"seq\":1,\"tool\":\"narwhal.layers\",\"arguments\":{{}},\"x\":1}}"
            ),
            format!("{{\"session\":\"{S}\",\"seq\":1,\"tool\":\"narwhal.layers\"}}"),
            format!(
                "{{\"session\":\"{S}\",\"seq\":1,\"seq\":2,\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}"
            ),
            format!(
                "{{\"session\":\"{S}\",\"seq\":1,\"tool\":\"narwhal.layers\",\"arguments\":{{\"a\":NaN}}}}"
            ),
            format!(
                "{{\"session\":\"{S}\",\"seq\":1,\"tool\":\"narwhal.layers\",\"arguments\":{{\"a\":1,\"a\":2}}}}"
            ),
            "[1,2,3]".to_owned(),
            "not json".to_owned(),
        ];
        for line in bad {
            let mut s = serving(t0);
            feed(&mut s, &format!("{line}\n"));
            s.tick(t0, true, &mut |_, _| {
                panic!("executed an invalid envelope: {line}")
            });
            assert_eq!(s.state(), Closed::Serving, "{line}");
            assert!(s.channel.sent.is_empty(), "{line}");
        }
        let mut s = serving(t0);
        s.channel.incoming.extend(b"\xff\xfe\n");
        s.tick(t0, true, &mut |_, _| unreachable!());
        assert_eq!(s.state(), Closed::Serving, "invalid UTF-8 closes");
    }

    #[test]
    fn replay_closes_after_a_served_request() {
        let t0 = Instant::now();
        let mut s = serving(t0);
        let line = format!(
            "{{\"session\":\"{S}\",\"seq\":3,\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}\n"
        );
        feed(&mut s, &line);
        s.tick(t0, true, &mut echo);
        assert!(!s.closed());
        feed(&mut s, &line);
        s.tick(t0, true, &mut |_, _| panic!("replayed"));
        assert_eq!(s.state(), Closed::Serving);
    }

    #[test]
    fn one_request_in_flight_until_the_reply_is_sent() {
        let t0 = Instant::now();
        let mut s = serving(t0);
        for seq in [1, 2] {
            feed(
                &mut s,
                &format!(
                    "{{\"session\":\"{S}\",\"seq\":{seq},\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}\n"
                ),
            );
        }
        s.channel.send_blocked = true;
        let mut count = 0;
        s.tick(t0, true, &mut |t, a| {
            count += 1;
            echo(t, a)
        });
        s.tick(t0, true, &mut |t, a| {
            count += 1;
            echo(t, a)
        });
        assert_eq!(count, 1, "second request must wait for the first reply");
        s.channel.send_blocked = false;
        s.tick(t0, true, &mut |t, a| {
            count += 1;
            echo(t, a)
        });
        s.tick(t0, true, &mut |t, a| {
            count += 1;
            echo(t, a)
        });
        assert_eq!(count, 2);
        let sent = String::from_utf8(s.channel.sent.clone()).unwrap();
        assert_eq!(sent.lines().count(), 2, "{sent}");
        assert!(sent.lines().nth(1).unwrap().contains("\"seq\":2"));
    }

    #[test]
    fn pending_data_expires_and_frames_are_bounded() {
        let t0 = Instant::now();
        let mut s = serving(t0);
        feed(&mut s, "{\"session\"");
        s.tick(t0, true, &mut |_, _| unreachable!());
        assert!(!s.closed());
        s.tick(
            t0 + PENDING_TIMEOUT - Duration::from_millis(1),
            true,
            &mut |_, _| unreachable!(),
        );
        assert!(!s.closed(), "not yet expired");
        s.tick(t0 + PENDING_TIMEOUT, true, &mut |_, _| unreachable!());
        assert_eq!(
            s.state(),
            Closed::Serving,
            "pending input expires after five seconds"
        );

        // Idle sessions do not expire.
        let mut s = serving(t0);
        s.tick(
            t0 + Duration::from_secs(3600),
            true,
            &mut |_, _| unreachable!(),
        );
        assert!(!s.closed());

        let mut s = serving(t0);
        s.channel
            .incoming
            .extend(std::iter::repeat_n(b'a', MAX_FRAME + 10));
        for _ in 0..(MAX_FRAME / (RECV_BUDGET - 2) + 2) {
            s.tick(t0, true, &mut |_, _| unreachable!());
        }
        assert_eq!(
            s.state(),
            Closed::Serving,
            "a frame without newline is bounded"
        );
        assert!(s.input.is_empty());
    }

    #[test]
    fn peer_eof_closes() {
        let t0 = Instant::now();
        let mut s = serving(t0);
        s.channel.eof = true;
        s.tick(t0, true, &mut |_, _| unreachable!());
        assert_eq!(s.state(), Closed::Serving);
        // A closed service never serves again.
        s.channel.eof = false;
        feed(
            &mut s,
            &format!(
                "{{\"session\":\"{S}\",\"seq\":1,\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}\n"
            ),
        );
        s.tick(t0, true, &mut |_, _| panic!("closed service executed"));
    }

    #[test]
    fn tool_allowlist_is_strict() {
        assert!(parse_tools("").is_none());
        assert!(parse_tools("narwhal.layers\nnarwhal.layers").is_none());
        assert!(parse_tools("narwhal.layers\n").is_none());
        assert!(parse_tools("Narwhal.Layers").is_none());
        assert_eq!(
            parse_tools("narwhal.a_b").unwrap(),
            vec!["narwhal.a_b".to_owned()]
        );
    }

    #[cfg(unix)]
    mod unix_host {
        use super::super::ExecuteFn;
        use super::super::unix::*;
        use super::S;
        use std::io::{Read, Write};
        use std::os::fd::IntoRawFd;
        use std::os::unix::net::UnixStream;
        use std::sync::Mutex;

        static HOST: Mutex<Option<(NhCallback, usize)>> = Mutex::new(None);
        static UNREGISTER_STATUS: Mutex<i32> = Mutex::new(NH_OK);
        static GUARD: Mutex<()> = Mutex::new(());

        unsafe extern "C" fn fake_register(
            cb: Option<NhCallback>,
            userdata: usize,
            out: *mut NhCallbackHandle,
        ) -> i32 {
            *HOST.lock().unwrap() = Some((cb.unwrap(), userdata));
            unsafe {
                *out = NhCallbackHandle {
                    slot: 1,
                    generation: 9,
                }
            };
            NH_OK
        }
        unsafe extern "C" fn fake_unregister(handle: NhCallbackHandle) -> i32 {
            assert_eq!(
                handle,
                NhCallbackHandle {
                    slot: 1,
                    generation: 9
                }
            );
            *UNREGISTER_STATUS.lock().unwrap()
        }
        unsafe extern "C" fn refusing_register(
            _: Option<NhCallback>,
            _: usize,
            _: *mut NhCallbackHandle,
        ) -> i32 {
            NH_CLOSED
        }
        unsafe extern "C" fn execute(
            _userdata: usize,
            tool: *const u8,
            tool_len: usize,
            _args: *const u8,
            _args_len: usize,
            out: *mut u8,
            cap: usize,
            len: *mut usize,
        ) -> i32 {
            let tool = unsafe { std::slice::from_raw_parts(tool, tool_len) };
            let mut reply = b"{\"tool\":\"".to_vec();
            reply.extend_from_slice(tool);
            reply.extend_from_slice(b"\"}");
            assert!(reply.len() <= cap);
            unsafe {
                std::ptr::copy_nonoverlapping(reply.as_ptr(), out, reply.len());
                *len = reply.len();
            }
            0
        }

        fn tick(kind: u32) {
            let (cb, userdata) = HOST.lock().unwrap().unwrap();
            unsafe {
                cb(
                    userdata,
                    NhEvent {
                        version: 1,
                        size: 32,
                        kind,
                        ..Default::default()
                    },
                )
            };
        }

        fn read_line(stream: &mut UnixStream) -> String {
            let mut out = Vec::new();
            let mut byte = [0u8];
            while stream.read(&mut byte).unwrap() == 1 && byte[0] != b'\n' {
                out.push(byte[0]);
            }
            String::from_utf8(out).unwrap()
        }

        #[test]
        fn native_pump_services_the_inherited_channel() {
            let _g = GUARD.lock().unwrap_or_else(|p| p.into_inner());
            // SAFETY: the only environment writer in this test binary, under GUARD.
            unsafe { std::env::set_var("NARWHAL3D_UI_READY", "1") };
            *UNREGISTER_STATUS.lock().unwrap() = NH_OK;
            let (app, mut client) = UnixStream::pair().unwrap();
            let (life_app, mut life_peer) = UnixStream::pair().unwrap();
            client
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            life_peer
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let handle = unsafe {
                attach_with(
                    app.into_raw_fd(),
                    life_app.into_raw_fd(),
                    S,
                    "narwhal.layers",
                    Some(execute),
                    0,
                    Some(fake_register),
                    Some(fake_unregister),
                )
            };
            assert!(handle > 0, "{handle}");
            // Nothing happens until the host pump ticks; other event kinds are ignored.
            tick(2);
            client.set_nonblocking(true).unwrap();
            let mut probe = [0u8; 8];
            assert!(
                client.read(&mut probe).is_err(),
                "no readiness without a pump tick"
            );
            client.set_nonblocking(false).unwrap();
            tick(1);
            assert_eq!(
                read_line(&mut client),
                format!("narwhal-automation-ready-v1 {S}")
            );
            writeln!(
                client,
                "{{\"session\":\"{S}\",\"seq\":1,\"tool\":\"narwhal.layers\",\"arguments\":{{}}}}"
            )
            .unwrap();
            tick(1);
            assert_eq!(
                read_line(&mut client),
                format!(
                    "{{\"session\":\"{S}\",\"seq\":1,\"result\":{{\"tool\":\"narwhal.layers\"}}}}"
                )
            );
            assert_eq!(closed(handle as u64), 0);
            // Peer EOF closes both descriptors; the lifetime peer observes EOF.
            drop(client);
            tick(1);
            assert_eq!(closed(handle as u64), 1);
            let mut b = [0u8; 1];
            assert_eq!(
                life_peer.read(&mut b).unwrap(),
                0,
                "lifetime EOF revokes the launcher"
            );
            // BUSY keeps the registration (and its memory); OK frees it.
            *UNREGISTER_STATUS.lock().unwrap() = NH_BUSY;
            assert_eq!(detach(handle as u64), NH_BUSY);
            *UNREGISTER_STATUS.lock().unwrap() = NH_OK;
            assert_eq!(detach(handle as u64), NH_OK);
            assert_eq!(detach(handle as u64), NH_STALE);
        }

        #[test]
        fn refusals_are_named_and_always_consume_descriptors() {
            let _g = GUARD.lock().unwrap_or_else(|p| p.into_inner());
            fn pair() -> (i32, UnixStream) {
                let (a, b) = UnixStream::pair().unwrap();
                (a.into_raw_fd(), b)
            }
            // Race-free: the peer sees EOF exactly when Rust closed our end.
            fn peer_eof(peer: &mut UnixStream) -> bool {
                peer.set_nonblocking(true).unwrap();
                matches!(peer.read(&mut [0u8; 1]), Ok(0))
            }
            type Case = (
                &'static str,
                &'static str,
                Option<ExecuteFn>,
                Option<RegisterFn>,
                i64,
            );
            let reg: Option<RegisterFn> = Some(fake_register);
            let cases: [Case; 5] = [
                (
                    S,
                    "narwhal.layers",
                    Some(execute),
                    None,
                    REFUSED_HOST_PUMP_UNAVAILABLE,
                ),
                (
                    "short",
                    "narwhal.layers",
                    Some(execute),
                    reg,
                    REFUSED_ARGUMENTS,
                ),
                (S, "", Some(execute), reg, REFUSED_ARGUMENTS),
                (S, "narwhal.layers", None, reg, REFUSED_ARGUMENTS),
                (
                    S,
                    "narwhal.layers",
                    Some(execute),
                    Some(refusing_register),
                    REFUSED_HOST_REGISTRATION,
                ),
            ];
            for (session, tools, exec, register, expected) in cases {
                let ((a, mut pa), (c, mut pc)) = (pair(), pair());
                let unregister: Option<UnregisterFn> =
                    register.map(|_| fake_unregister as UnregisterFn);
                let r = unsafe { attach_with(a, c, session, tools, exec, 0, register, unregister) };
                assert_eq!(r, expected, "{session} {tools}");
                assert!(
                    peer_eof(&mut pa) && peer_eof(&mut pc),
                    "refusal must close owned descriptors"
                );
            }
            // The same descriptor twice, or stdio, is refused without touching it.
            let (a, mut pa) = pair();
            let r = unsafe {
                attach_with(
                    a,
                    a,
                    S,
                    "narwhal.layers",
                    Some(execute),
                    0,
                    reg,
                    Some(fake_unregister),
                )
            };
            assert_eq!(r, REFUSED_DESCRIPTOR);
            assert!(!peer_eof(&mut pa));
            let r = unsafe {
                attach_with(
                    a,
                    1,
                    S,
                    "narwhal.layers",
                    Some(execute),
                    0,
                    reg,
                    Some(fake_unregister),
                )
            };
            assert_eq!(r, REFUSED_DESCRIPTOR);
            assert!(!peer_eof(&mut pa));
            unsafe { libc::close(a) };
            // A listener is never a connected inherited endpoint.
            let path = std::env::temp_dir().join(format!("nw-a7-listen-{}", std::process::id()));
            let _ = std::fs::remove_file(&path);
            let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
            let (e, _pe) = pair();
            let r = unsafe {
                attach_with(
                    listener.into_raw_fd(),
                    e,
                    S,
                    "narwhal.layers",
                    Some(execute),
                    0,
                    reg,
                    Some(fake_unregister),
                )
            };
            let _ = std::fs::remove_file(&path);
            assert_eq!(r, REFUSED_DESCRIPTOR);
            assert!(!validate_descriptor(0) && !validate_descriptor(1) && !validate_descriptor(2));
        }
    }
}
