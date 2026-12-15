//! Narwhal 3D native contributor SDK facade and offline conformance harness (#235).
//!
//! Wraps the version-1 C host ABI published in `native/host_core/include/host_core.h`.
//! This crate provides:
//! - Safe Rust session, callback, scheduled-task, and typed lifetime-scope wrappers
//!   with panic-free FFI boundaries and nonblocking `BUSY` drain-fence handling.
//! - Deterministic `NormalizedInput` scalar event encoding.
//! - Offline `FakeHost` fault-injection harness and reusable `run_conformance_suite`.
//!
//! Non-claims: This is **not** a stable unrestricted Blender plugin API, does not
//! expose Blender DNA/RNA pointers, and does not provide geometry, document-edit,
//! rendering, or Undo authority.

pub mod abi;
pub mod facade;
pub mod fake_host;
pub mod input;

pub use abi::{
    abi_config, abi_event, abi_input_key, input_abi, AbsentRuntimeBackend, CallbackHandle, Config,
    DocumentHandle, Event, HostBackend, HostCoreBackend, InputCallback, InputEvent, InputResult,
    ObjectHandle, SdkError, SessionHandle, TaskHandle, TaskState, WindowHandle, TASK_LIMIT,
    VERSION,
};
pub use facade::{
    CallbackRegistration, EventHandler, HostSession, InputDisposition, InputHandler,
    InputRegistration,
};
pub use fake_host::{
    run_conformance_suite, ConformanceFailure, ConformanceReport, FakeHost, FaultPolicy,
    TraceEntry, TraceOp,
};
pub use input::{
    NormalizedInput, KIND_BUTTON, KIND_CUSTOM_MIN, KIND_KEY, KIND_POINTER_MOVE,
    KIND_SCHEDULED_TICK, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT,
};
