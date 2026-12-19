//! Versioned C host ABI contract types, status mapping, and backend trait.
//!
//! This module wraps only the currently published version-1 contract in
//! `native/host_core/include/host_core.h`. It does not expose Blender pointers,
//! DNA/RNA access, geometry/document authority, or an unrestricted plugin API.

use std::fmt;
use std::mem::size_of;

pub use narwhal_host_core::input as input_abi;
pub use narwhal_host_core::input::{InputCallback, InputEvent, InputResult};
pub use narwhal_host_core::scheduler::{
    PumpResult, TaskHandle, TaskReceipt, TaskResult, CANCELLED, CLOSED, COMPLETED, QUEUED, RUNNING,
    TASK_LIMIT,
};
pub use narwhal_host_core::services::{
    DocumentHandle, DocumentResult, RedrawCallback, RedrawResult, WindowHandle, WindowResult,
};
pub use narwhal_host_core::{
    Callback, CallbackHandle, CallbackResult, Config, Event, ObjectHandle, ObjectResult,
    SessionHandle, SessionResult, BUSY, CAPACITY, FAILED, MALFORMED, OK, STALE, VERSION,
    VERSION_MISMATCH,
};

/// Typed error surface mapped from the version-1 C host ABI status codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SdkError {
    Malformed,
    VersionMismatch,
    Capacity,
    Stale,
    Busy,
    Failed,
    Closed,
    AbsentRuntime,
    UnknownStatus(i32),
}

impl SdkError {
    /// Convert a raw C ABI status code into `Result<(), SdkError>`.
    pub fn from_status(status: i32) -> Result<(), Self> {
        match status {
            OK => Ok(()),
            MALFORMED => Err(Self::Malformed),
            VERSION_MISMATCH => Err(Self::VersionMismatch),
            CAPACITY => Err(Self::Capacity),
            STALE => Err(Self::Stale),
            BUSY => Err(Self::Busy),
            FAILED => Err(Self::Failed),
            CLOSED => Err(Self::Closed),
            other => Err(Self::UnknownStatus(other)),
        }
    }

    /// Map an `SdkError` back to its canonical C ABI status code where defined.
    pub fn to_status(self) -> i32 {
        match self {
            Self::Malformed => MALFORMED,
            Self::VersionMismatch => VERSION_MISMATCH,
            Self::Capacity => CAPACITY,
            Self::Stale => STALE,
            Self::Busy => BUSY,
            Self::Failed | Self::AbsentRuntime => FAILED,
            Self::Closed => CLOSED,
            Self::UnknownStatus(code) => code,
        }
    }
}

impl fmt::Display for SdkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed => write!(f, "malformed host ABI argument or struct"),
            Self::VersionMismatch => write!(f, "host ABI version mismatch"),
            Self::Capacity => write!(f, "host registry capacity exhausted"),
            Self::Stale => write!(f, "stale or cross-session host handle"),
            Self::Busy => write!(f, "host session or task is busy (in-flight fence active)"),
            Self::Failed => write!(f, "host operation failed or registry poisoned"),
            Self::Closed => write!(f, "host task/redraw queue is closed"),
            Self::AbsentRuntime => write!(f, "native host runtime is absent or not attached"),
            Self::UnknownStatus(code) => write!(f, "unknown host ABI status code {code}"),
        }
    }
}

impl std::error::Error for SdkError {}

/// Lifecycle state of a scheduled scalar-event task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Queued,
    Running,
    Completed,
    Cancelled,
}

impl TaskState {
    pub fn from_raw(state: u32) -> Result<Self, SdkError> {
        match state {
            QUEUED => Ok(Self::Queued),
            RUNNING => Ok(Self::Running),
            COMPLETED => Ok(Self::Completed),
            CANCELLED => Ok(Self::Cancelled),
            _ => Err(SdkError::Malformed),
        }
    }
}

/// Build a canonical version-1 `Config` with exact struct size and zeroed reserved field.
pub const fn abi_config() -> Config {
    Config {
        version: VERSION,
        size: size_of::<Config>() as u32,
        reserved: 0,
    }
}

/// Build a canonical version-1 `Event` with exact struct size and zeroed reserved field.
///
/// Rejects reserved `kind == 0`.
pub fn abi_event(object: ObjectHandle, kind: u32, payload: u64) -> Result<Event, SdkError> {
    if kind == 0 {
        return Err(SdkError::Malformed);
    }
    Ok(Event {
        version: VERSION,
        size: size_of::<Event>() as u32,
        object,
        kind,
        reserved: 0,
        payload,
    })
}

/// Build a canonical version-1 `InputEvent` for a key press/release/repeat with
/// optional single-scalar UTF-8 text. Validates against `host_core::input::validate`.
pub fn abi_input_key(
    window: WindowHandle,
    value: u32,
    code: u32,
    modifiers: u32,
    text: &str,
) -> Result<InputEvent, SdkError> {
    let bytes = text.as_bytes();
    if bytes.len() > input_abi::TEXT_BYTES {
        return Err(SdkError::Malformed);
    }
    let mut buf = [0u8; input_abi::TEXT_BYTES];
    buf[..bytes.len()].copy_from_slice(bytes);
    let event = InputEvent {
        version: VERSION,
        size: size_of::<InputEvent>() as u32,
        window,
        kind: input_abi::KIND_KEY,
        value,
        code,
        host_code: 0,
        modifiers,
        flags: 0,
        x: 0,
        y: 0,
        text_len: bytes.len() as u32,
        text: buf,
        area: 0,
        area_index: 0,
        region: 0,
        region_x: 0,
        region_y: 0,
        region_width: 0,
        region_height: 0,
        reserved: 0,
    };
    SdkError::from_status(input_abi::validate(&event))?;
    Ok(event)
}

/// Raw C-ABI-shaped host backend contract.
///
/// Implemented by `HostCoreBackend` (delegating to `narwhal_host_core::nh_*`),
/// `AbsentRuntimeBackend` (deterministic absent-runtime errors), and
/// `FakeHost` (offline conformance and fault-injection harness).
///
/// # Safety
/// Implementors MUST uphold the version-1 `host_core` C ABI memory-safety
/// invariants that `HostSession` relies on:
/// - If `callback_register` returns a non-`OK` status, the backend MUST NOT
///   retain or invoke `callback` or `userdata`.
/// - Once `callback_unregister` or `session_destroy` returns `OK`, no in-flight
///   or future invocation of that callback may access its `userdata`.
/// - `redraw_dispatch` MUST invoke `callback` synchronously on the calling
///   thread, without overlapping calls or retaining `userdata` after return.
pub unsafe trait HostBackend {
    /// Returns `false` when no native host runtime is linked or attached.
    fn is_available(&self) -> bool {
        true
    }

    fn session_create(&self, config: Config) -> SessionResult;
    fn session_destroy(&self, session: SessionHandle) -> i32;

    fn object_create(&self, session: SessionHandle) -> ObjectResult;
    fn object_invalidate(&self, session: SessionHandle, object: ObjectHandle) -> i32;

    /// # Safety
    /// Same contract as `nh_callback_register`: callback code and userdata must
    /// remain valid until `callback_unregister` or `session_destroy` returns `OK`.
    /// The callback must never unwind across the C ABI.
    unsafe fn callback_register(
        &self,
        session: SessionHandle,
        callback: Option<Callback>,
        userdata: usize,
    ) -> CallbackResult;
    fn callback_unregister(&self, session: SessionHandle, callback: CallbackHandle) -> i32;
    fn dispatch(&self, session: SessionHandle, event: Event) -> i32;

    fn task_submit(&self, session: SessionHandle, event: Event) -> TaskResult;
    fn task_poll(&self, session: SessionHandle, task: TaskHandle) -> TaskReceipt;
    fn task_cancel(&self, session: SessionHandle, task: TaskHandle) -> i32;
    fn task_release(&self, session: SessionHandle, task: TaskHandle) -> i32;
    fn tasks_close(&self, session: SessionHandle) -> i32;
    fn tasks_pump(&self, session: SessionHandle, budget: u32) -> PumpResult;

    fn document_create(&self, session: SessionHandle) -> DocumentResult;
    fn window_create(&self, session: SessionHandle, doc: DocumentHandle) -> WindowResult;
    fn document_invalidate(&self, session: SessionHandle, doc: DocumentHandle) -> i32;
    fn window_invalidate(&self, session: SessionHandle, window: WindowHandle) -> i32;
    fn redraw_request(&self, session: SessionHandle, window: WindowHandle) -> i32;

    /// # Safety
    /// Same contract as `nh_redraw_dispatch`: callback and userdata must remain
    /// valid through synchronous completion and must never unwind.
    unsafe fn redraw_dispatch(
        &self,
        session: SessionHandle,
        window: WindowHandle,
        callback: Option<RedrawCallback>,
        userdata: usize,
    ) -> RedrawResult;

    /// # Safety
    /// Same contract as `nh_input_register`: callback code and userdata must
    /// remain valid until `input_unregister` or `session_destroy` returns `OK`.
    /// The callback must never unwind across the C ABI.
    unsafe fn input_register(
        &self,
        session: SessionHandle,
        callback: Option<InputCallback>,
        userdata: usize,
    ) -> CallbackResult;
    fn input_unregister(&self, session: SessionHandle, callback: CallbackHandle) -> i32;
    fn input_capture(
        &self,
        session: SessionHandle,
        window: WindowHandle,
        callback: CallbackHandle,
    ) -> i32;
    fn input_release(
        &self,
        session: SessionHandle,
        window: WindowHandle,
        callback: CallbackHandle,
    ) -> i32;
    fn input_dispatch(&self, session: SessionHandle, event: InputEvent) -> InputResult;
}

/// Real backend delegating directly to the published `narwhal_host_core` C ABI.
#[derive(Clone, Copy, Debug, Default)]
pub struct HostCoreBackend;

// SAFETY: `narwhal_host_core` enforces the version-1 C ABI drain-fence and
// synchronous redraw-dispatch invariants.
unsafe impl HostBackend for HostCoreBackend {
    fn session_create(&self, config: Config) -> SessionResult {
        narwhal_host_core::nh_session_create(config)
    }

    fn session_destroy(&self, session: SessionHandle) -> i32 {
        narwhal_host_core::nh_session_destroy(session)
    }

    fn object_create(&self, session: SessionHandle) -> ObjectResult {
        narwhal_host_core::nh_object_create(session)
    }

    fn object_invalidate(&self, session: SessionHandle, object: ObjectHandle) -> i32 {
        narwhal_host_core::nh_object_invalidate(session, object)
    }

    unsafe fn callback_register(
        &self,
        session: SessionHandle,
        callback: Option<Callback>,
        userdata: usize,
    ) -> CallbackResult {
        // SAFETY: Caller upholds the `nh_callback_register` lifetime and no-unwind contract.
        unsafe { narwhal_host_core::nh_callback_register(session, callback, userdata) }
    }

    fn callback_unregister(&self, session: SessionHandle, callback: CallbackHandle) -> i32 {
        narwhal_host_core::nh_callback_unregister(session, callback)
    }

    fn dispatch(&self, session: SessionHandle, event: Event) -> i32 {
        narwhal_host_core::nh_dispatch(session, event)
    }

    fn task_submit(&self, session: SessionHandle, event: Event) -> TaskResult {
        narwhal_host_core::scheduler::nh_task_submit(session, event)
    }

    fn task_poll(&self, session: SessionHandle, task: TaskHandle) -> TaskReceipt {
        narwhal_host_core::scheduler::nh_task_poll(session, task)
    }

    fn task_cancel(&self, session: SessionHandle, task: TaskHandle) -> i32 {
        narwhal_host_core::scheduler::nh_task_cancel(session, task)
    }

    fn task_release(&self, session: SessionHandle, task: TaskHandle) -> i32 {
        narwhal_host_core::scheduler::nh_task_release(session, task)
    }

    fn tasks_close(&self, session: SessionHandle) -> i32 {
        narwhal_host_core::scheduler::nh_tasks_close(session)
    }

    fn tasks_pump(&self, session: SessionHandle, budget: u32) -> PumpResult {
        narwhal_host_core::scheduler::nh_tasks_pump(session, budget)
    }

    fn document_create(&self, session: SessionHandle) -> DocumentResult {
        narwhal_host_core::services::nh_document_create(session)
    }

    fn window_create(&self, session: SessionHandle, doc: DocumentHandle) -> WindowResult {
        narwhal_host_core::services::nh_window_create(session, doc)
    }

    fn document_invalidate(&self, session: SessionHandle, doc: DocumentHandle) -> i32 {
        narwhal_host_core::services::nh_document_invalidate(session, doc)
    }

    fn window_invalidate(&self, session: SessionHandle, window: WindowHandle) -> i32 {
        narwhal_host_core::services::nh_window_invalidate(session, window)
    }

    fn redraw_request(&self, session: SessionHandle, window: WindowHandle) -> i32 {
        narwhal_host_core::services::nh_redraw_request(session, window)
    }

    unsafe fn redraw_dispatch(
        &self,
        session: SessionHandle,
        window: WindowHandle,
        callback: Option<RedrawCallback>,
        userdata: usize,
    ) -> RedrawResult {
        // SAFETY: Caller upholds the `nh_redraw_dispatch` lifetime and no-unwind contract.
        unsafe {
            narwhal_host_core::services::nh_redraw_dispatch(session, window, callback, userdata)
        }
    }

    unsafe fn input_register(
        &self,
        session: SessionHandle,
        callback: Option<InputCallback>,
        userdata: usize,
    ) -> CallbackResult {
        // SAFETY: Caller upholds the `nh_input_register` lifetime and no-unwind contract.
        unsafe { narwhal_host_core::input::nh_input_register(session, callback, userdata) }
    }

    fn input_unregister(&self, session: SessionHandle, callback: CallbackHandle) -> i32 {
        narwhal_host_core::input::nh_input_unregister(session, callback)
    }

    fn input_capture(
        &self,
        session: SessionHandle,
        window: WindowHandle,
        callback: CallbackHandle,
    ) -> i32 {
        narwhal_host_core::input::nh_input_capture(session, window, callback)
    }

    fn input_release(
        &self,
        session: SessionHandle,
        window: WindowHandle,
        callback: CallbackHandle,
    ) -> i32 {
        narwhal_host_core::input::nh_input_release(session, window, callback)
    }

    fn input_dispatch(&self, session: SessionHandle, event: InputEvent) -> InputResult {
        narwhal_host_core::input::nh_input_dispatch(session, event)
    }
}

/// Deterministic backend representing an absent or unattached native host runtime.
///
/// Every facade call against this backend fails explicitly with
/// `SdkError::AbsentRuntime` instead of silently succeeding or panicking.
#[derive(Clone, Copy, Debug, Default)]
pub struct AbsentRuntimeBackend;

// SAFETY: `AbsentRuntimeBackend` never stores or invokes callbacks.
unsafe impl HostBackend for AbsentRuntimeBackend {
    fn is_available(&self) -> bool {
        false
    }

    fn session_create(&self, _config: Config) -> SessionResult {
        SessionResult {
            status: FAILED,
            handle: SessionHandle::default(),
        }
    }

    fn session_destroy(&self, _session: SessionHandle) -> i32 {
        FAILED
    }

    fn object_create(&self, _session: SessionHandle) -> ObjectResult {
        ObjectResult {
            status: FAILED,
            handle: ObjectHandle::default(),
        }
    }

    fn object_invalidate(&self, _session: SessionHandle, _object: ObjectHandle) -> i32 {
        FAILED
    }

    unsafe fn callback_register(
        &self,
        _session: SessionHandle,
        _callback: Option<Callback>,
        _userdata: usize,
    ) -> CallbackResult {
        CallbackResult {
            status: FAILED,
            handle: CallbackHandle::default(),
        }
    }

    fn callback_unregister(&self, _session: SessionHandle, _callback: CallbackHandle) -> i32 {
        FAILED
    }

    fn dispatch(&self, _session: SessionHandle, _event: Event) -> i32 {
        FAILED
    }

    fn task_submit(&self, _session: SessionHandle, _event: Event) -> TaskResult {
        TaskResult {
            status: FAILED,
            handle: TaskHandle::default(),
        }
    }

    fn task_poll(&self, _session: SessionHandle, _task: TaskHandle) -> TaskReceipt {
        TaskReceipt {
            status: FAILED,
            state: 0,
        }
    }

    fn task_cancel(&self, _session: SessionHandle, _task: TaskHandle) -> i32 {
        FAILED
    }

    fn task_release(&self, _session: SessionHandle, _task: TaskHandle) -> i32 {
        FAILED
    }

    fn tasks_close(&self, _session: SessionHandle) -> i32 {
        FAILED
    }

    fn tasks_pump(&self, _session: SessionHandle, _budget: u32) -> PumpResult {
        PumpResult {
            status: FAILED,
            completed: 0,
        }
    }

    fn document_create(&self, _session: SessionHandle) -> DocumentResult {
        DocumentResult {
            status: FAILED,
            handle: DocumentHandle::default(),
        }
    }

    fn window_create(&self, _session: SessionHandle, _doc: DocumentHandle) -> WindowResult {
        WindowResult {
            status: FAILED,
            handle: WindowHandle::default(),
        }
    }

    fn document_invalidate(&self, _session: SessionHandle, _doc: DocumentHandle) -> i32 {
        FAILED
    }

    fn window_invalidate(&self, _session: SessionHandle, _window: WindowHandle) -> i32 {
        FAILED
    }

    fn redraw_request(&self, _session: SessionHandle, _window: WindowHandle) -> i32 {
        FAILED
    }

    unsafe fn redraw_dispatch(
        &self,
        _session: SessionHandle,
        _window: WindowHandle,
        _callback: Option<RedrawCallback>,
        _userdata: usize,
    ) -> RedrawResult {
        RedrawResult {
            status: FAILED,
            delivered: 0,
        }
    }

    unsafe fn input_register(
        &self,
        _session: SessionHandle,
        _callback: Option<InputCallback>,
        _userdata: usize,
    ) -> CallbackResult {
        CallbackResult {
            status: FAILED,
            handle: CallbackHandle::default(),
        }
    }

    fn input_unregister(&self, _session: SessionHandle, _callback: CallbackHandle) -> i32 {
        FAILED
    }

    fn input_capture(
        &self,
        _session: SessionHandle,
        _window: WindowHandle,
        _callback: CallbackHandle,
    ) -> i32 {
        FAILED
    }

    fn input_release(
        &self,
        _session: SessionHandle,
        _window: WindowHandle,
        _callback: CallbackHandle,
    ) -> i32 {
        FAILED
    }

    fn input_dispatch(&self, _session: SessionHandle, _event: InputEvent) -> InputResult {
        InputResult {
            status: FAILED,
            handled: 0,
            delivered: 0,
        }
    }
}
