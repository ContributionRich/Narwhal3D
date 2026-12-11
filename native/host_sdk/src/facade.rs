//! Safe Rust contributor SDK facade over the version-1 C host ABI.
//!
//! Enforces:
//! - Explicit absent-runtime detection (`SdkError::AbsentRuntime`).
//! - Canonical ABI version/size/reserved initialization (`abi_config`, `abi_event`).
//! - Panic-free FFI boundaries (`catch_unwind` trampolines with safe panic-payload
//!   disposal) so Rust panics never unwind across `extern "C"`.
//! - Nonblocking drain-fence safety: callback userdata is never freed if
//!   `callback_unregister` returns `SdkError::Busy`, dropped guards disable
//!   future delivery, and `close_and_destroy` returns `Err((self, err))` on
//!   `Busy` so callers can retry teardown cleanly.

use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::abi::{
    abi_config, abi_event, input_abi, CallbackHandle, Config, DocumentHandle, Event, HostBackend,
    InputEvent, InputResult, ObjectHandle, SdkError, SessionHandle, TaskHandle, TaskState,
    WindowHandle, FAILED, OK,
};
use crate::input::NormalizedInput;

/// Extension event handler invoked from the host callback trampoline.
///
/// Implementations must cooperate and return promptly. Never spin waiting for
/// same-session teardown inside `on_event`.
pub trait EventHandler: Send + 'static {
    /// Handle a decoded normalized input event (or `Err(SdkError::Malformed)`
    /// if the raw scalar event did not match a valid normalized encoding).
    fn on_event(
        &mut self,
        object: ObjectHandle,
        input: Result<NormalizedInput, SdkError>,
        raw: Event,
    );
}

/// Safely drop a caught panic payload inside a secondary unwind boundary so a
/// panicking payload destructor can never unwind across `extern "C"`.
fn dispose_panic_payload(payload: Box<dyn Any + Send>) {
    if let Err(secondary) = catch_unwind(AssertUnwindSafe(move || drop(payload))) {
        std::mem::forget(secondary);
    }
}

struct CallbackBox<H: EventHandler> {
    handler: Mutex<H>,
    caught_panics: AtomicUsize,
    disabled: AtomicBool,
}

unsafe extern "C" fn event_trampoline<H: EventHandler>(userdata: usize, event: Event) {
    if userdata == 0 {
        return;
    }
    // SAFETY: `userdata` is a valid pointer to `CallbackBox<H>` kept alive until
    // `callback_unregister` or `session_destroy` returns `OK`.
    let state = unsafe { &*(userdata as *const CallbackBox<H>) };
    if state.disabled.load(Ordering::SeqCst) {
        return;
    }
    let decoded = NormalizedInput::decode(event.kind, event.payload);
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let mut guard = state
            .handler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.on_event(event.object, decoded, event);
    }));
    if let Err(payload) = outcome {
        state.caught_panics.fetch_add(1, Ordering::SeqCst);
        dispose_panic_payload(payload);
    }
}

struct RedrawBox<F> {
    hook: F,
    hook_error: Option<SdkError>,
    panicked: bool,
}

unsafe extern "C" fn redraw_trampoline<F>(userdata: usize, window: WindowHandle) -> i32
where
    F: FnMut(WindowHandle) -> Result<(), SdkError>,
{
    if userdata == 0 {
        return FAILED;
    }
    // SAFETY: `userdata` points to a stack-local `RedrawBox<F>` valid for the
    // duration of the synchronous `redraw_dispatch` call.
    let state = unsafe { &mut *(userdata as *mut RedrawBox<F>) };
    match catch_unwind(AssertUnwindSafe(|| (state.hook)(window))) {
        Ok(Ok(())) => OK,
        Ok(Err(err)) => {
            state.hook_error = Some(err);
            FAILED
        }
        Err(payload) => {
            state.panicked = true;
            dispose_panic_payload(payload);
            FAILED
        }
    }
}

/// Owned registration guard for a host callback, tied to the parent `HostSession`
/// lifetime so the session cannot be destroyed while the guard is active.
///
/// Prefer calling [`CallbackRegistration::unregister`] explicitly so `Busy`
/// drain-fence errors can be retried cleanly without leaking handler state.
pub struct CallbackRegistration<'s, B: HostBackend, H: EventHandler> {
    backend: &'s B,
    session: SessionHandle,
    handle: CallbackHandle,
    box_ptr: *mut CallbackBox<H>,
    active: bool,
}

impl<'s, B: HostBackend, H: EventHandler> CallbackRegistration<'s, B, H> {
    /// Raw handle assigned by the host registry.
    pub fn handle(&self) -> CallbackHandle {
        self.handle
    }

    /// Number of Rust panics intercepted at the FFI boundary for this handler.
    pub fn caught_panics(&self) -> usize {
        if !self.active || self.box_ptr.is_null() {
            return 0;
        }
        // SAFETY: `box_ptr` remains valid while `self.active` is true.
        unsafe { (*self.box_ptr).caught_panics.load(Ordering::SeqCst) }
    }

    /// Clone a snapshot of the handler state and release the handler mutex
    /// before returning, avoiding lock reentrancy if the caller subsequently
    /// dispatches events.
    pub fn snapshot_handler(&self) -> H
    where
        H: Clone,
    {
        // SAFETY: `box_ptr` remains valid while `self` is alive and `active`.
        let state = unsafe { &*self.box_ptr };
        let guard = state
            .handler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.clone()
    }

    /// Unregister the callback and recover the owned handler.
    ///
    /// If the host returns `SdkError::Busy`, nothing was torn down: the
    /// registration and userdata stay alive and are returned in `Err((self, err))`
    /// so the caller can retry after in-flight dispatch finishes.
    pub fn unregister(mut self) -> Result<H, (Self, SdkError)> {
        if !self.backend.is_available() {
            return Err((self, SdkError::AbsentRuntime));
        }
        let status = self.backend.callback_unregister(self.session, self.handle);
        match SdkError::from_status(status) {
            Ok(()) => {
                self.active = false;
                // SAFETY: `callback_unregister` returned `OK`, establishing the
                // drain fence: no in-flight or future callback can access `box_ptr`.
                let boxed = unsafe { Box::from_raw(self.box_ptr) };
                self.box_ptr = std::ptr::null_mut();
                Ok(boxed
                    .handler
                    .into_inner()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()))
            }
            Err(err) => Err((self, err)),
        }
    }
}

impl<B: HostBackend, H: EventHandler> Drop for CallbackRegistration<'_, B, H> {
    fn drop(&mut self) {
        if !self.active || self.box_ptr.is_null() {
            return;
        }
        // Disable future callback delivery immediately before attempting teardown.
        // SAFETY: `box_ptr` is valid while `self.active` is true.
        unsafe {
            (*self.box_ptr).disabled.store(true, Ordering::SeqCst);
        }
        if self.backend.is_available() {
            let status = self.backend.callback_unregister(self.session, self.handle);
            if status == OK {
                self.active = false;
                // SAFETY: `OK` establishes the drain fence; safe to reclaim.
                unsafe {
                    drop(Box::from_raw(self.box_ptr));
                }
                self.box_ptr = std::ptr::null_mut();
            }
            // If `BUSY` or `FAILED`, `disabled` suppresses new deliveries and
            // `box_ptr` is intentionally not freed so an in-flight callback
            // cannot dereference freed memory.
        }
    }
}

/// Disposition returned by a safe Rust [`InputHandler`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputDisposition {
    Pass,
    Handled,
}

/// Native normalized input-event handler invoked from `nh_input_dispatch`.
///
/// Implementations must return promptly and never spin awaiting same-session
/// teardown inside `on_input`. Panics are intercepted at the FFI boundary and
/// mapped to `PASS` so they never unwind across `extern "C"` or falsely consume
/// host events.
pub trait InputHandler: Send + 'static {
    fn on_input(&mut self, event: InputEvent) -> InputDisposition;
}

struct InputCallbackBox<H: InputHandler> {
    handler: Mutex<H>,
    caught_panics: AtomicUsize,
    disabled: AtomicBool,
}

unsafe extern "C" fn input_trampoline<H: InputHandler>(userdata: usize, event: InputEvent) -> u32 {
    if userdata == 0 {
        return input_abi::PASS;
    }
    // SAFETY: `userdata` is a valid pointer to `InputCallbackBox<H>` kept alive
    // until `input_unregister` or `session_destroy` returns `OK`.
    let state = unsafe { &*(userdata as *const InputCallbackBox<H>) };
    if state.disabled.load(Ordering::SeqCst) {
        return input_abi::PASS;
    }
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let mut guard = state
            .handler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.on_input(event)
    }));
    match outcome {
        Ok(InputDisposition::Handled) => input_abi::HANDLED,
        Ok(InputDisposition::Pass) => input_abi::PASS,
        Err(payload) => {
            state.caught_panics.fetch_add(1, Ordering::SeqCst);
            dispose_panic_payload(payload);
            input_abi::PASS
        }
    }
}

/// Owned registration guard for a native input callback, tied to the parent
/// `HostSession` lifetime.
pub struct InputRegistration<'s, B: HostBackend, H: InputHandler> {
    backend: &'s B,
    session: SessionHandle,
    handle: CallbackHandle,
    box_ptr: *mut InputCallbackBox<H>,
    active: bool,
}

impl<'s, B: HostBackend, H: InputHandler> InputRegistration<'s, B, H> {
    /// Raw callback handle assigned by the host registry.
    pub fn handle(&self) -> CallbackHandle {
        self.handle
    }

    /// Number of Rust panics intercepted at the FFI boundary for this handler.
    pub fn caught_panics(&self) -> usize {
        if !self.active || self.box_ptr.is_null() {
            return 0;
        }
        // SAFETY: `box_ptr` remains valid while `self.active` is true.
        unsafe { (*self.box_ptr).caught_panics.load(Ordering::SeqCst) }
    }

    /// Clone a snapshot of the handler state and release the mutex before returning.
    pub fn snapshot_handler(&self) -> H
    where
        H: Clone,
    {
        // SAFETY: `box_ptr` remains valid while `self` is alive and `active`.
        let state = unsafe { &*self.box_ptr };
        let guard = state
            .handler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.clone()
    }

    /// Push this input handler onto `window`'s capture stack.
    pub fn capture(&self, window: WindowHandle) -> Result<(), SdkError> {
        if !self.backend.is_available() {
            return Err(SdkError::AbsentRuntime);
        }
        SdkError::from_status(
            self.backend
                .input_capture(self.session, window, self.handle),
        )
    }

    /// Remove this input handler from `window`'s capture stack.
    pub fn release(&self, window: WindowHandle) -> Result<(), SdkError> {
        if !self.backend.is_available() {
            return Err(SdkError::AbsentRuntime);
        }
        SdkError::from_status(
            self.backend
                .input_release(self.session, window, self.handle),
        )
    }

    /// Unregister the input callback (ending all its captures) and recover `H`.
    ///
    /// On `SdkError::Busy`, nothing was torn down: the guard and userdata stay
    /// alive and are returned in `Err((self, err))` for clean retry.
    pub fn unregister(mut self) -> Result<H, (Self, SdkError)> {
        if !self.backend.is_available() {
            return Err((self, SdkError::AbsentRuntime));
        }
        let status = self.backend.input_unregister(self.session, self.handle);
        match SdkError::from_status(status) {
            Ok(()) => {
                self.active = false;
                // SAFETY: `input_unregister` returned `OK`, establishing the
                // drain fence: no in-flight or future callback can access `box_ptr`.
                let boxed = unsafe { Box::from_raw(self.box_ptr) };
                self.box_ptr = std::ptr::null_mut();
                Ok(boxed
                    .handler
                    .into_inner()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()))
            }
            Err(err) => Err((self, err)),
        }
    }
}

impl<B: HostBackend, H: InputHandler> Drop for InputRegistration<'_, B, H> {
    fn drop(&mut self) {
        if !self.active || self.box_ptr.is_null() {
            return;
        }
        // SAFETY: `box_ptr` is valid while `self.active` is true.
        unsafe {
            (*self.box_ptr).disabled.store(true, Ordering::SeqCst);
        }
        if self.backend.is_available() {
            let status = self.backend.input_unregister(self.session, self.handle);
            if status == OK {
                self.active = false;
                // SAFETY: `OK` establishes the drain fence; safe to reclaim.
                unsafe {
                    drop(Box::from_raw(self.box_ptr));
                }
                self.box_ptr = std::ptr::null_mut();
            }
        }
    }
}

/// Safe Rust handle to a version-1 host session.
pub struct HostSession<'a, B: HostBackend> {
    backend: &'a B,
    handle: SessionHandle,
    destroyed: bool,
}

impl<'a, B: HostBackend> HostSession<'a, B> {
    /// Open a new session using the canonical version-1 ABI config.
    pub fn open(backend: &'a B) -> Result<Self, SdkError> {
        Self::open_with_config(backend, abi_config())
    }

    /// Open a new session with an explicit `Config` (useful for ABI negotiation tests).
    pub fn open_with_config(backend: &'a B, config: Config) -> Result<Self, SdkError> {
        if !backend.is_available() {
            return Err(SdkError::AbsentRuntime);
        }
        let result = backend.session_create(config);
        SdkError::from_status(result.status)?;
        Ok(Self {
            backend,
            handle: result.handle,
            destroyed: false,
        })
    }

    /// Raw session handle assigned by the host registry.
    pub fn handle(&self) -> SessionHandle {
        self.handle
    }

    fn check_available(&self) -> Result<(), SdkError> {
        if !self.backend.is_available() {
            return Err(SdkError::AbsentRuntime);
        }
        if self.destroyed {
            return Err(SdkError::Stale);
        }
        Ok(())
    }

    /// Allocate a generic event-target object handle within this session.
    pub fn create_object(&self) -> Result<ObjectHandle, SdkError> {
        self.check_available()?;
        let res = self.backend.object_create(self.handle);
        SdkError::from_status(res.status)?;
        Ok(res.handle)
    }

    /// Invalidate a generic object handle and cancel its queued tasks.
    pub fn invalidate_object(&self, object: ObjectHandle) -> Result<(), SdkError> {
        self.check_available()?;
        SdkError::from_status(self.backend.object_invalidate(self.handle, object))
    }

    /// Register a safe Rust event handler behind a panic-catching FFI trampoline.
    ///
    /// The returned guard borrows `self`, preventing session destruction while
    /// the registration guard is still active.
    pub fn register_handler<'s, H: EventHandler>(
        &'s self,
        handler: H,
    ) -> Result<CallbackRegistration<'s, B, H>, SdkError> {
        self.check_available()?;
        let boxed = Box::new(CallbackBox {
            handler: Mutex::new(handler),
            caught_panics: AtomicUsize::new(0),
            disabled: AtomicBool::new(false),
        });
        let box_ptr = Box::into_raw(boxed);
        // SAFETY: `event_trampoline<H>` never unwinds, and `box_ptr` stays valid
        // until `CallbackRegistration::unregister` or `Drop` sees `OK`.
        let res = unsafe {
            self.backend.callback_register(
                self.handle,
                Some(event_trampoline::<H>),
                box_ptr as usize,
            )
        };
        if let Err(err) = SdkError::from_status(res.status) {
            // Registration failed, so host never stored `box_ptr`. Reclaim now.
            // SAFETY: `box_ptr` was just allocated by `Box::into_raw` and rejected.
            unsafe {
                drop(Box::from_raw(box_ptr));
            }
            return Err(err);
        }
        Ok(CallbackRegistration {
            backend: self.backend,
            session: self.handle,
            handle: res.handle,
            box_ptr,
            active: true,
        })
    }

    /// Register a safe Rust native input handler behind a panic-catching FFI trampoline.
    pub fn register_input_handler<'s, H: InputHandler>(
        &'s self,
        handler: H,
    ) -> Result<InputRegistration<'s, B, H>, SdkError> {
        self.check_available()?;
        let boxed = Box::new(InputCallbackBox {
            handler: Mutex::new(handler),
            caught_panics: AtomicUsize::new(0),
            disabled: AtomicBool::new(false),
        });
        let box_ptr = Box::into_raw(boxed);
        // SAFETY: `input_trampoline<H>` never unwinds, and `box_ptr` stays valid
        // until `InputRegistration::unregister` or `Drop` sees `OK`.
        let res = unsafe {
            self.backend
                .input_register(self.handle, Some(input_trampoline::<H>), box_ptr as usize)
        };
        if let Err(err) = SdkError::from_status(res.status) {
            // SAFETY: `box_ptr` was just allocated by `Box::into_raw` and rejected.
            unsafe {
                drop(Box::from_raw(box_ptr));
            }
            return Err(err);
        }
        Ok(InputRegistration {
            backend: self.backend,
            session: self.handle,
            handle: res.handle,
            box_ptr,
            active: true,
        })
    }

    /// Synchronously dispatch a normalized `InputEvent` to registered input handlers.
    pub fn dispatch_native_input(&self, event: InputEvent) -> Result<InputResult, SdkError> {
        self.check_available()?;
        let res = self.backend.input_dispatch(self.handle, event);
        SdkError::from_status(res.status)?;
        Ok(res)
    }

    /// Synchronously dispatch a normalized input event to registered callbacks.
    pub fn dispatch_input(
        &self,
        object: ObjectHandle,
        input: NormalizedInput,
    ) -> Result<(), SdkError> {
        self.check_available()?;
        let (kind, payload) = input.encode()?;
        let event = abi_event(object, kind, payload)?;
        self.dispatch_raw(event)
    }

    /// Synchronously dispatch a raw versioned `Event` (for conformance/negative tests).
    pub fn dispatch_raw(&self, event: Event) -> Result<(), SdkError> {
        self.check_available()?;
        SdkError::from_status(self.backend.dispatch(self.handle, event))
    }

    /// Queue a normalized input event for cooperative FIFO execution.
    pub fn submit_input(
        &self,
        object: ObjectHandle,
        input: NormalizedInput,
    ) -> Result<TaskHandle, SdkError> {
        self.check_available()?;
        let (kind, payload) = input.encode()?;
        let event = abi_event(object, kind, payload)?;
        self.submit_raw(event)
    }

    /// Queue a raw versioned `Event` for cooperative FIFO execution.
    pub fn submit_raw(&self, event: Event) -> Result<TaskHandle, SdkError> {
        self.check_available()?;
        let res = self.backend.task_submit(self.handle, event);
        SdkError::from_status(res.status)?;
        Ok(res.handle)
    }

    /// Poll the lifecycle state of a queued/running/terminal task receipt.
    pub fn poll_task(&self, task: TaskHandle) -> Result<TaskState, SdkError> {
        self.check_available()?;
        let receipt = self.backend.task_poll(self.handle, task);
        SdkError::from_status(receipt.status)?;
        TaskState::from_raw(receipt.state)
    }

    /// Cooperatively cancel a queued task (idempotent for already-cancelled tasks).
    pub fn cancel_task(&self, task: TaskHandle) -> Result<(), SdkError> {
        self.check_available()?;
        SdkError::from_status(self.backend.task_cancel(self.handle, task))
    }

    /// Explicitly release a terminal (`Completed` or `Cancelled`) task receipt.
    pub fn release_task(&self, task: TaskHandle) -> Result<(), SdkError> {
        self.check_available()?;
        SdkError::from_status(self.backend.task_release(self.handle, task))
    }

    /// Close the task and redraw queue: cancels queued tasks, clears pending
    /// redraws, and permanently rejects new submissions/redraws.
    pub fn close_tasks(&self) -> Result<(), SdkError> {
        self.check_available()?;
        SdkError::from_status(self.backend.tasks_close(self.handle))
    }

    /// Execute at most `budget` (`1..=64`) tasks queued at entry in FIFO order.
    pub fn pump_tasks(&self, budget: u32) -> Result<u32, SdkError> {
        self.check_available()?;
        let res = self.backend.tasks_pump(self.handle, budget);
        SdkError::from_status(res.status)?;
        Ok(res.completed)
    }

    /// Create a typed document lifetime scope token (not geometry/Undo authority).
    pub fn create_document(&self) -> Result<DocumentHandle, SdkError> {
        self.check_available()?;
        let res = self.backend.document_create(self.handle);
        SdkError::from_status(res.status)?;
        Ok(res.handle)
    }

    /// Create a typed window lifetime scope bound to `doc`.
    pub fn create_window(&self, doc: DocumentHandle) -> Result<WindowHandle, SdkError> {
        self.check_available()?;
        let res = self.backend.window_create(self.handle, doc);
        SdkError::from_status(res.status)?;
        Ok(res.handle)
    }

    /// Invalidate a document scope and atomically cascade to all its windows.
    pub fn invalidate_document(&self, doc: DocumentHandle) -> Result<(), SdkError> {
        self.check_available()?;
        SdkError::from_status(self.backend.document_invalidate(self.handle, doc))
    }

    /// Invalidate a single window lifetime scope.
    pub fn invalidate_window(&self, window: WindowHandle) -> Result<(), SdkError> {
        self.check_available()?;
        SdkError::from_status(self.backend.window_invalidate(self.handle, window))
    }

    /// Publish a coalesced redraw request for `window` (worker-callable).
    pub fn request_redraw(&self, window: WindowHandle) -> Result<(), SdkError> {
        self.check_available()?;
        SdkError::from_status(self.backend.redraw_request(self.handle, window))
    }

    /// Dispatch a pending coalesced redraw on the owning host thread.
    ///
    /// Returns `Ok(true)` if a pending redraw was delivered and accepted by `hook`,
    /// `Ok(false)` if no redraw was pending, or `Err(err)` if the hook returned
    /// a typed error (preserved verbatim), panicked (caught at FFI boundary and
    /// mapped to `SdkError::Failed`), or the handle/session was invalid.
    /// Failed or panicking hooks leave the redraw request pending for retry.
    pub fn dispatch_redraw<F>(&self, window: WindowHandle, hook: F) -> Result<bool, SdkError>
    where
        F: FnMut(WindowHandle) -> Result<(), SdkError>,
    {
        self.check_available()?;
        let mut state = RedrawBox {
            hook,
            hook_error: None,
            panicked: false,
        };
        // SAFETY: `redraw_trampoline<F>` catches panics and `state` outlives
        // the synchronous `redraw_dispatch` call.
        let res = unsafe {
            self.backend.redraw_dispatch(
                self.handle,
                window,
                Some(redraw_trampoline::<F>),
                (&mut state as *mut RedrawBox<F>) as usize,
            )
        };
        if res.status == FAILED {
            if let Some(hook_err) = state.hook_error {
                return Err(hook_err);
            }
        }
        SdkError::from_status(res.status)?;
        Ok(res.delivered != 0)
    }

    /// Perform ordered nonblocking teardown: close task/redraw queues, then
    /// destroy the session.
    ///
    /// If `tasks_close` succeeds and `session_destroy` subsequently returns
    /// `Busy` (or another error), the session handle is returned in
    /// `Err((self, err))` for retry, but the already-completed queue close is
    /// not rolled back (queued tasks remain cancelled and pending redraws
    /// cleared; retrying `close_and_destroy` is safe because `tasks_close` is
    /// idempotent on a live closed session).
    pub fn close_and_destroy(mut self) -> Result<(), (Self, SdkError)> {
        if !self.backend.is_available() {
            return Err((self, SdkError::AbsentRuntime));
        }
        if self.destroyed {
            return Err((self, SdkError::Stale));
        }
        if let Err(err) = SdkError::from_status(self.backend.tasks_close(self.handle)) {
            return Err((self, err));
        }
        if let Err(err) = SdkError::from_status(self.backend.session_destroy(self.handle)) {
            return Err((self, err));
        }
        self.destroyed = true;
        Ok(())
    }
}

impl<B: HostBackend> Drop for HostSession<'_, B> {
    fn drop(&mut self) {
        if !self.destroyed && self.backend.is_available() {
            let _ = self.backend.tasks_close(self.handle);
            if self.backend.session_destroy(self.handle) == OK {
                self.destroyed = true;
            }
        }
    }
}
