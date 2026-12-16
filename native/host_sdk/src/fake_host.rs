//! Offline fake-host implementation and reusable conformance suite.
//!
//! `FakeHost` mirrors the exact version-1 `host_core` ABI semantics in an
//! isolated, per-instance registry (no global static contention), adds
//! deterministic call tracing for teardown-order verification, and exposes
//! `FaultPolicy` knobs for testing ABI mismatches, capacity limits, absent
//! runtime, poisoned registries, and `BUSY` retry flows.
//!
//! `run_conformance_suite` executes the full contract suite against any
//! `HostBackend` — both `FakeHost` and the real `HostCoreBackend`.

use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, TryLockError};

use crate::abi::{
    abi_config, abi_event, abi_input_key, input_abi, Callback, CallbackHandle, CallbackResult,
    Config, DocumentHandle, DocumentResult, Event, HostBackend, InputCallback, InputEvent,
    InputResult, ObjectHandle, ObjectResult, PumpResult, RedrawCallback, RedrawResult, SdkError,
    SessionHandle, SessionResult, TaskHandle, TaskReceipt, TaskResult, TaskState, WindowHandle,
    WindowResult, BUSY, CANCELLED, CAPACITY, CLOSED, COMPLETED, FAILED, MALFORMED, OK, QUEUED,
    RUNNING, STALE, TASK_LIMIT, VERSION, VERSION_MISMATCH,
};
use crate::facade::{EventHandler, HostSession, InputDisposition, InputHandler};
use crate::input::{NormalizedInput, MOD_CTRL, MOD_SHIFT};

/// Operations recorded by `FakeHost` for teardown and lifecycle ordering checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TraceOp {
    SessionCreate,
    SessionDestroy,
    ObjectCreate,
    ObjectInvalidate,
    CallbackRegister,
    CallbackUnregister,
    Dispatch,
    TaskSubmit,
    TaskPoll,
    TaskCancel,
    TaskRelease,
    TasksClose,
    TasksPump,
    DocumentCreate,
    WindowCreate,
    DocumentInvalidate,
    WindowInvalidate,
    RedrawRequest,
    RedrawDispatch,
    InputRegister,
    InputUnregister,
    InputCapture,
    InputRelease,
    InputDispatch,
}

/// Single recorded host ABI invocation in `FakeHost`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraceEntry {
    pub op: TraceOp,
    pub status: i32,
}

/// Configurable fault-injection and capacity policy for `FakeHost`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaultPolicy {
    pub available: bool,
    pub force_version_mismatch: bool,
    pub force_busy_on_unregister: bool,
    pub force_busy_on_close: bool,
    pub force_busy_on_destroy: bool,
    pub force_failed_poison: bool,
    pub max_sessions: usize,
    pub max_objects: usize,
    pub max_callbacks: usize,
    pub max_tasks: usize,
}

impl Default for FaultPolicy {
    fn default() -> Self {
        Self {
            available: true,
            force_version_mismatch: false,
            force_busy_on_unregister: false,
            force_busy_on_close: false,
            force_busy_on_destroy: false,
            force_failed_poison: false,
            max_sessions: 16,
            max_objects: 64,
            max_callbacks: 32,
            max_tasks: TASK_LIMIT,
        }
    }
}

struct Entry<T> {
    generation: u32,
    value: T,
}

#[derive(Clone, Copy)]
enum FakeObject {
    Generic,
    Document,
    Window {
        document: DocumentHandle,
        redraw: bool,
    },
}

struct FakeTask {
    event: Event,
    state: u32,
}

struct FakeCapture {
    window: WindowHandle,
    stack: Vec<CallbackHandle>,
}

struct FakeSession {
    objects: Vec<Option<Entry<FakeObject>>>,
    callbacks: Vec<Option<Entry<(Callback, usize)>>>,
    in_flight: bool,
    tasks: Vec<Option<Entry<FakeTask>>>,
    accepting_tasks: bool,
    input_callbacks: Vec<Option<Entry<(InputCallback, usize)>>>,
    captures: Vec<FakeCapture>,
    focus: Option<WindowHandle>,
}

fn live_window(s: &mut FakeSession, w: WindowHandle) -> bool {
    matches!(
        get(&mut s.objects, w.slot, w.generation),
        Some(FakeObject::Window { .. })
    )
}

fn live_input_callback(s: &mut FakeSession, c: CallbackHandle) -> bool {
    get(&mut s.input_callbacks, c.slot, c.generation).is_some()
}

fn prune_captures(s: &mut FakeSession) {
    let mut captures = std::mem::take(&mut s.captures);
    captures.retain_mut(|c| {
        if !live_window(s, c.window) {
            return false;
        }
        c.stack.retain(|&h| live_input_callback(s, h));
        !c.stack.is_empty()
    });
    s.captures = captures;
}

/// Process-wide monotonic generation allocator shared across all `FakeHost`
/// instances so handles from separate fake hosts never collide.
static GLOBAL_FAKE_GENERATION: AtomicU32 = AtomicU32::new(1);

struct FakeState {
    last_generation: u32,
    sessions: Vec<Option<Entry<FakeSession>>>,
    policy: FaultPolicy,
    trace: Vec<TraceEntry>,
}

fn insert<T>(
    items: &mut Vec<Option<Entry<T>>>,
    limit: usize,
    generation: u32,
    value: T,
) -> Option<u32> {
    let slot = items
        .iter()
        .position(Option::is_none)
        .unwrap_or(items.len());
    if slot >= limit {
        return None;
    }
    let entry = Some(Entry { generation, value });
    if slot == items.len() {
        items.push(entry);
    } else {
        items[slot] = entry;
    }
    Some(slot as u32 + 1)
}

fn get<T>(items: &mut [Option<Entry<T>>], slot: u32, generation: u32) -> Option<&mut T> {
    let e = items.get_mut(slot.checked_sub(1)? as usize)?.as_mut()?;
    (e.generation == generation).then_some(&mut e.value)
}

fn validate_event(event: Event) -> i32 {
    if event.version != VERSION {
        VERSION_MISMATCH
    } else if event.size != size_of::<Event>() as u32 || event.reserved != 0 || event.kind == 0 {
        MALFORMED
    } else {
        OK
    }
}

impl FakeState {
    fn generation(&mut self) -> Option<u32> {
        let g = GLOBAL_FAKE_GENERATION
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |cur| cur.checked_add(1))
            .ok()?;
        self.last_generation = g;
        Some(g)
    }

    fn session(&mut self, h: SessionHandle) -> Option<&mut FakeSession> {
        get(&mut self.sessions, h.slot, h.generation)
    }

    fn idle_session(&mut self, h: SessionHandle) -> Result<&mut FakeSession, i32> {
        let s = self.session(h).ok_or(STALE)?;
        if s.in_flight {
            return Err(BUSY);
        }
        Ok(s)
    }

    fn record(&mut self, op: TraceOp, status: i32) -> i32 {
        self.trace.push(TraceEntry { op, status });
        status
    }
}

/// Isolated, thread-safe fake host conforming to version-1 `host_core` ABI.
pub struct FakeHost {
    state: Mutex<FakeState>,
}

impl Default for FakeHost {
    fn default() -> Self {
        Self::new(FaultPolicy::default())
    }
}

impl FakeHost {
    pub fn new(policy: FaultPolicy) -> Self {
        Self {
            state: Mutex::new(FakeState {
                last_generation: 0,
                sessions: Vec::new(),
                policy,
                trace: Vec::new(),
            }),
        }
    }

    /// Mutate the active fault policy between steps (e.g. clear `BUSY` before retry).
    pub fn set_policy(&self, f: impl FnOnce(&mut FaultPolicy)) {
        if let Ok(mut guard) = self.state.lock() {
            f(&mut guard.policy);
        }
    }

    /// Snapshot the recorded ABI call trace.
    pub fn trace(&self) -> Vec<TraceEntry> {
        self.state
            .lock()
            .map(|g| g.trace.clone())
            .unwrap_or_default()
    }

    /// Clear the recorded ABI call trace.
    pub fn clear_trace(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.trace.clear();
        }
    }

    fn locked(&self, op: TraceOp, f: impl FnOnce(&mut FakeState) -> i32) -> i32 {
        match self.state.try_lock() {
            Ok(mut guard) => {
                let status = if guard.policy.force_failed_poison {
                    FAILED
                } else {
                    f(&mut guard)
                };
                guard.record(op, status)
            }
            Err(TryLockError::WouldBlock) => BUSY,
            Err(TryLockError::Poisoned(_)) => FAILED,
        }
    }
}

// SAFETY: `FakeHost` enforces the version-1 C ABI drain-fence, failed-register
// non-retention, and synchronous redraw-dispatch invariants.
unsafe impl HostBackend for FakeHost {
    fn is_available(&self) -> bool {
        self.state
            .lock()
            .map(|g| g.policy.available)
            .unwrap_or(false)
    }

    fn session_create(&self, config: Config) -> SessionResult {
        let mut handle = SessionHandle::default();
        let status = self.locked(TraceOp::SessionCreate, |r| {
            if r.policy.force_version_mismatch || config.version != VERSION {
                return VERSION_MISMATCH;
            }
            if config.size != size_of::<Config>() as u32 || config.reserved != 0 {
                return MALFORMED;
            }
            let max_sessions = r.policy.max_sessions;
            let Some(generation) = r.generation() else {
                return CAPACITY;
            };
            let s = FakeSession {
                objects: Vec::new(),
                callbacks: Vec::new(),
                in_flight: false,
                tasks: Vec::new(),
                accepting_tasks: true,
                input_callbacks: Vec::new(),
                captures: Vec::new(),
                focus: None,
            };
            let Some(slot) = insert(&mut r.sessions, max_sessions, generation, s) else {
                return CAPACITY;
            };
            handle = SessionHandle { slot, generation };
            OK
        });
        SessionResult { status, handle }
    }

    fn session_destroy(&self, session: SessionHandle) -> i32 {
        self.locked(TraceOp::SessionDestroy, |r| {
            if r.policy.force_busy_on_destroy {
                return BUSY;
            }
            if let Err(status) = r.idle_session(session) {
                return status;
            }
            r.sessions[session.slot as usize - 1] = None;
            OK
        })
    }

    fn object_create(&self, session: SessionHandle) -> ObjectResult {
        let mut handle = ObjectHandle::default();
        let status = self.locked(TraceOp::ObjectCreate, |r| {
            let max_objects = r.policy.max_objects;
            let Some(generation) = r.generation() else {
                return CAPACITY;
            };
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            let Some(slot) = insert(&mut s.objects, max_objects, generation, FakeObject::Generic)
            else {
                return CAPACITY;
            };
            handle = ObjectHandle { slot, generation };
            OK
        });
        ObjectResult { status, handle }
    }

    fn object_invalidate(&self, session: SessionHandle, object: ObjectHandle) -> i32 {
        self.locked(TraceOp::ObjectInvalidate, |r| {
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            if !matches!(
                get(&mut s.objects, object.slot, object.generation),
                Some(FakeObject::Generic)
            ) {
                return STALE;
            }
            s.objects[object.slot as usize - 1] = None;
            for entry in s.tasks.iter_mut().flatten() {
                if entry.value.event.object == object && entry.value.state == QUEUED {
                    entry.value.state = CANCELLED;
                }
            }
            OK
        })
    }

    unsafe fn callback_register(
        &self,
        session: SessionHandle,
        callback: Option<Callback>,
        userdata: usize,
    ) -> CallbackResult {
        let mut handle = CallbackHandle::default();
        let status = self.locked(TraceOp::CallbackRegister, |r| {
            let Some(cb) = callback else {
                return MALFORMED;
            };
            let max_callbacks = r.policy.max_callbacks;
            let Some(generation) = r.generation() else {
                return CAPACITY;
            };
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            let Some(slot) = insert(&mut s.callbacks, max_callbacks, generation, (cb, userdata))
            else {
                return CAPACITY;
            };
            handle = CallbackHandle { slot, generation };
            OK
        });
        CallbackResult { status, handle }
    }

    fn callback_unregister(&self, session: SessionHandle, callback: CallbackHandle) -> i32 {
        self.locked(TraceOp::CallbackUnregister, |r| {
            if r.policy.force_busy_on_unregister {
                return BUSY;
            }
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            if get(&mut s.callbacks, callback.slot, callback.generation).is_none() {
                return STALE;
            }
            s.callbacks[callback.slot as usize - 1] = None;
            OK
        })
    }

    fn dispatch(&self, session: SessionHandle, event: Event) -> i32 {
        let mut snapshot = Vec::new();
        let status = self.locked(TraceOp::Dispatch, |r| {
            let v = validate_event(event);
            if v != OK {
                return v;
            }
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            if !matches!(
                get(&mut s.objects, event.object.slot, event.object.generation),
                Some(FakeObject::Generic)
            ) {
                return STALE;
            }
            for item in s.callbacks.iter().flatten() {
                snapshot.push(item.value);
            }
            s.in_flight = true;
            OK
        });
        if status != OK {
            return status;
        }
        for (callback, userdata) in snapshot {
            // SAFETY: In-flight fence protects callback and userdata without holding mutex.
            unsafe { callback(userdata, event) };
        }
        match self.state.lock() {
            Ok(mut r) => match r.session(session) {
                Some(s) => {
                    s.in_flight = false;
                    OK
                }
                None => STALE,
            },
            Err(_) => FAILED,
        }
    }

    fn task_submit(&self, session: SessionHandle, event: Event) -> TaskResult {
        let mut handle = TaskHandle::default();
        let status = self.locked(TraceOp::TaskSubmit, |r| {
            let v = validate_event(event);
            if v != OK {
                return v;
            }
            let max_tasks = r.policy.max_tasks;
            let Some(s) = r.session(session) else {
                return STALE;
            };
            if !s.accepting_tasks {
                return CLOSED;
            }
            if !matches!(
                get(&mut s.objects, event.object.slot, event.object.generation),
                Some(FakeObject::Generic)
            ) {
                return STALE;
            }
            if s.tasks.len() >= max_tasks && s.tasks.iter().all(Option::is_some) {
                return CAPACITY;
            }
            let Some(generation) = r.generation() else {
                return CAPACITY;
            };
            let Some(s) = r.session(session) else {
                return STALE;
            };
            let Some(slot) = insert(
                &mut s.tasks,
                max_tasks,
                generation,
                FakeTask {
                    event,
                    state: QUEUED,
                },
            ) else {
                return CAPACITY;
            };
            handle = TaskHandle { slot, generation };
            OK
        });
        TaskResult { status, handle }
    }

    fn task_poll(&self, session: SessionHandle, task: TaskHandle) -> TaskReceipt {
        let mut state = 0;
        let status = self.locked(TraceOp::TaskPoll, |r| {
            let Some(s) = r.session(session) else {
                return STALE;
            };
            let Some(t) = get(&mut s.tasks, task.slot, task.generation) else {
                return STALE;
            };
            state = t.state;
            OK
        });
        TaskReceipt { status, state }
    }

    fn task_cancel(&self, session: SessionHandle, task: TaskHandle) -> i32 {
        self.locked(TraceOp::TaskCancel, |r| {
            let Some(s) = r.session(session) else {
                return STALE;
            };
            let Some(t) = get(&mut s.tasks, task.slot, task.generation) else {
                return STALE;
            };
            match t.state {
                QUEUED | CANCELLED => {
                    t.state = CANCELLED;
                    OK
                }
                RUNNING => BUSY,
                _ => CLOSED,
            }
        })
    }

    fn task_release(&self, session: SessionHandle, task: TaskHandle) -> i32 {
        self.locked(TraceOp::TaskRelease, |r| {
            let Some(s) = r.session(session) else {
                return STALE;
            };
            let Some(t) = get(&mut s.tasks, task.slot, task.generation) else {
                return STALE;
            };
            if matches!(t.state, QUEUED | RUNNING) {
                return BUSY;
            }
            s.tasks[task.slot as usize - 1] = None;
            OK
        })
    }

    fn tasks_close(&self, session: SessionHandle) -> i32 {
        self.locked(TraceOp::TasksClose, |r| {
            if r.policy.force_busy_on_close {
                return BUSY;
            }
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            s.accepting_tasks = false;
            for item in s.objects.iter_mut().flatten() {
                if let FakeObject::Window { redraw, .. } = &mut item.value {
                    *redraw = false;
                }
            }
            for task in s.tasks.iter_mut().flatten() {
                if task.value.state == QUEUED {
                    task.value.state = CANCELLED;
                }
            }
            OK
        })
    }

    fn tasks_pump(&self, session: SessionHandle, budget: u32) -> PumpResult {
        let mut completed = 0;
        if budget == 0 || budget as usize > TASK_LIMIT {
            let _ = self.locked(TraceOp::TasksPump, |_| MALFORMED);
            return PumpResult {
                status: MALFORMED,
                completed,
            };
        }
        let mut watermark = 0;
        let status = self.locked(TraceOp::TasksPump, |r| {
            if let Err(e) = r.idle_session(session) {
                return e;
            }
            watermark = r.last_generation;
            OK
        });
        if status != OK {
            return PumpResult { status, completed };
        }
        for _ in 0..budget {
            let mut snapshot = Vec::new();
            let mut picked = None;
            let step_status = match self.state.try_lock() {
                Ok(mut r) => {
                    let s = match r.idle_session(session) {
                        Ok(s) => s,
                        Err(e) => {
                            return PumpResult {
                                status: e,
                                completed,
                            }
                        }
                    };
                    let next = s
                        .tasks
                        .iter()
                        .enumerate()
                        .filter_map(|(i, e)| {
                            let e = e.as_ref()?;
                            (e.value.state == QUEUED && e.generation <= watermark)
                                .then_some((i, e.generation))
                        })
                        .min_by_key(|(_, generation)| *generation);
                    if let Some((slot, generation)) = next {
                        let Some(task) = s
                            .tasks
                            .get_mut(slot)
                            .and_then(Option::as_mut)
                            .map(|e| &mut e.value)
                        else {
                            return PumpResult {
                                status: FAILED,
                                completed,
                            };
                        };
                        task.state = RUNNING;
                        picked = Some((slot, generation, task.event));
                        for cb in s.callbacks.iter().flatten() {
                            snapshot.push(cb.value);
                        }
                        s.in_flight = true;
                    }
                    OK
                }
                Err(TryLockError::WouldBlock) => BUSY,
                Err(TryLockError::Poisoned(_)) => FAILED,
            };
            if step_status != OK {
                return PumpResult {
                    status: step_status,
                    completed,
                };
            }
            let Some((slot, generation, event)) = picked else {
                break;
            };
            for (callback, userdata) in snapshot {
                // SAFETY: In-flight fence active; mutex not held.
                unsafe { callback(userdata, event) };
            }
            let done_status = match self.state.lock() {
                Ok(mut r) => match r.session(session) {
                    Some(s) => {
                        s.in_flight = false;
                        match get(&mut s.tasks, slot as u32 + 1, generation) {
                            Some(task) => {
                                task.state = COMPLETED;
                                OK
                            }
                            None => FAILED,
                        }
                    }
                    None => STALE,
                },
                Err(_) => FAILED,
            };
            if done_status != OK {
                return PumpResult {
                    status: done_status,
                    completed,
                };
            }
            completed += 1;
        }
        PumpResult {
            status: OK,
            completed,
        }
    }

    fn document_create(&self, session: SessionHandle) -> DocumentResult {
        let mut handle = DocumentHandle::default();
        let status = self.locked(TraceOp::DocumentCreate, |r| {
            let max_objects = r.policy.max_objects;
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            if !s.accepting_tasks {
                return CLOSED;
            }
            if s.objects.len() >= max_objects && s.objects.iter().all(Option::is_some) {
                return CAPACITY;
            }
            let Some(generation) = r.generation() else {
                return CAPACITY;
            };
            let Some(s) = r.session(session) else {
                return STALE;
            };
            let Some(slot) = insert(
                &mut s.objects,
                max_objects,
                generation,
                FakeObject::Document,
            ) else {
                return CAPACITY;
            };
            handle = DocumentHandle { slot, generation };
            OK
        });
        DocumentResult { status, handle }
    }

    fn window_create(&self, session: SessionHandle, doc: DocumentHandle) -> WindowResult {
        let mut handle = WindowHandle::default();
        let status = self.locked(TraceOp::WindowCreate, |r| {
            let max_objects = r.policy.max_objects;
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            if !matches!(
                get(&mut s.objects, doc.slot, doc.generation),
                Some(FakeObject::Document)
            ) {
                return STALE;
            }
            if !s.accepting_tasks {
                return CLOSED;
            }
            if s.objects.len() >= max_objects && s.objects.iter().all(Option::is_some) {
                return CAPACITY;
            }
            let Some(generation) = r.generation() else {
                return CAPACITY;
            };
            let Some(s) = r.session(session) else {
                return STALE;
            };
            let Some(slot) = insert(
                &mut s.objects,
                max_objects,
                generation,
                FakeObject::Window {
                    document: doc,
                    redraw: false,
                },
            ) else {
                return CAPACITY;
            };
            handle = WindowHandle { slot, generation };
            OK
        });
        WindowResult { status, handle }
    }

    fn document_invalidate(&self, session: SessionHandle, doc: DocumentHandle) -> i32 {
        self.locked(TraceOp::DocumentInvalidate, |r| {
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            if !matches!(
                get(&mut s.objects, doc.slot, doc.generation),
                Some(FakeObject::Document)
            ) {
                return STALE;
            }
            for item in &mut s.objects {
                if matches!(
                    item.as_ref().map(|e| e.value),
                    Some(FakeObject::Window { document, .. }) if document == doc
                ) {
                    *item = None;
                }
            }
            s.objects[doc.slot as usize - 1] = None;
            OK
        })
    }

    fn window_invalidate(&self, session: SessionHandle, window: WindowHandle) -> i32 {
        self.locked(TraceOp::WindowInvalidate, |r| {
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            if !matches!(
                get(&mut s.objects, window.slot, window.generation),
                Some(FakeObject::Window { .. })
            ) {
                return STALE;
            }
            s.objects[window.slot as usize - 1] = None;
            OK
        })
    }

    fn redraw_request(&self, session: SessionHandle, window: WindowHandle) -> i32 {
        self.locked(TraceOp::RedrawRequest, |r| {
            let Some(s) = r.session(session) else {
                return STALE;
            };
            if !s.accepting_tasks {
                return CLOSED;
            }
            let Some(FakeObject::Window { redraw, .. }) =
                get(&mut s.objects, window.slot, window.generation)
            else {
                return STALE;
            };
            *redraw = true;
            OK
        })
    }

    unsafe fn redraw_dispatch(
        &self,
        session: SessionHandle,
        window: WindowHandle,
        callback: Option<RedrawCallback>,
        userdata: usize,
    ) -> RedrawResult {
        let Some(cb) = callback else {
            let _ = self.locked(TraceOp::RedrawDispatch, |_| MALFORMED);
            return RedrawResult {
                status: MALFORMED,
                delivered: 0,
            };
        };
        let mut dispatch = false;
        let status = match self.state.try_lock() {
            Ok(mut r) => {
                let s = if r.policy.force_failed_poison {
                    FAILED
                } else {
                    match r.idle_session(session) {
                        Ok(s) => {
                            if !s.accepting_tasks {
                                CLOSED
                            } else if let Some(FakeObject::Window { redraw, .. }) =
                                get(&mut s.objects, window.slot, window.generation)
                            {
                                if *redraw {
                                    *redraw = false;
                                    s.in_flight = true;
                                    dispatch = true;
                                }
                                OK
                            } else {
                                STALE
                            }
                        }
                        Err(e) => e,
                    }
                };
                if s != OK || !dispatch {
                    r.record(TraceOp::RedrawDispatch, s)
                } else {
                    s
                }
            }
            Err(TryLockError::WouldBlock) => BUSY,
            Err(TryLockError::Poisoned(_)) => FAILED,
        };
        if status != OK || !dispatch {
            return RedrawResult {
                status,
                delivered: 0,
            };
        }
        // SAFETY: In-flight fence protects synchronous callback outside lock.
        let hook_result = unsafe { cb(userdata, window) };
        let final_status = match self.state.lock() {
            Ok(mut r) => {
                let out = match r.session(session) {
                    Some(s) => {
                        if hook_result != OK {
                            if let Some(FakeObject::Window { redraw, .. }) =
                                get(&mut s.objects, window.slot, window.generation)
                            {
                                *redraw = true;
                            }
                        }
                        s.in_flight = false;
                        if hook_result == OK {
                            OK
                        } else {
                            FAILED
                        }
                    }
                    None => STALE,
                };
                r.record(TraceOp::RedrawDispatch, out)
            }
            Err(_) => FAILED,
        };
        RedrawResult {
            status: final_status,
            delivered: u32::from(final_status == OK),
        }
    }

    unsafe fn input_register(
        &self,
        session: SessionHandle,
        callback: Option<InputCallback>,
        userdata: usize,
    ) -> CallbackResult {
        let mut handle = CallbackHandle::default();
        let status = self.locked(TraceOp::InputRegister, |r| {
            let Some(callback) = callback else {
                return MALFORMED;
            };
            let max_callbacks = r.policy.max_callbacks;
            let Some(generation) = r.generation() else {
                return CAPACITY;
            };
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            let Some(slot) = insert(
                &mut s.input_callbacks,
                max_callbacks,
                generation,
                (callback, userdata),
            ) else {
                return CAPACITY;
            };
            handle = CallbackHandle { slot, generation };
            OK
        });
        CallbackResult { status, handle }
    }

    fn input_unregister(&self, session: SessionHandle, callback: CallbackHandle) -> i32 {
        self.locked(TraceOp::InputUnregister, |r| {
            if r.policy.force_busy_on_unregister {
                return BUSY;
            }
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            if !live_input_callback(s, callback) {
                return STALE;
            }
            if let Some(slot) = callback
                .slot
                .checked_sub(1)
                .and_then(|i| s.input_callbacks.get_mut(i as usize))
            {
                *slot = None;
            }
            prune_captures(s);
            OK
        })
    }

    fn input_capture(
        &self,
        session: SessionHandle,
        window: WindowHandle,
        callback: CallbackHandle,
    ) -> i32 {
        self.locked(TraceOp::InputCapture, |r| {
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            if !s.accepting_tasks {
                return CLOSED;
            }
            if !live_window(s, window) || !live_input_callback(s, callback) {
                return STALE;
            }
            prune_captures(s);
            let index = match s.captures.iter().position(|c| c.window == window) {
                Some(i) => i,
                None => {
                    s.captures.push(FakeCapture {
                        window,
                        stack: Vec::new(),
                    });
                    s.captures.len() - 1
                }
            };
            let stack = &mut s.captures[index].stack;
            if stack.contains(&callback) {
                return MALFORMED;
            }
            if stack.len() == input_abi::CAPTURE_DEPTH {
                return CAPACITY;
            }
            stack.push(callback);
            OK
        })
    }

    fn input_release(
        &self,
        session: SessionHandle,
        window: WindowHandle,
        callback: CallbackHandle,
    ) -> i32 {
        self.locked(TraceOp::InputRelease, |r| {
            let s = match r.idle_session(session) {
                Ok(s) => s,
                Err(e) => return e,
            };
            prune_captures(s);
            let Some(c) = s.captures.iter_mut().find(|c| c.window == window) else {
                return STALE;
            };
            let Some(i) = c.stack.iter().position(|&x| x == callback) else {
                return STALE;
            };
            c.stack.remove(i);
            prune_captures(s);
            OK
        })
    }

    fn input_dispatch(&self, session: SessionHandle, event: InputEvent) -> InputResult {
        let mut chain: Vec<(InputCallback, usize, bool)> = Vec::new();
        let mut delivered_event = event;
        let status = match self.state.try_lock() {
            Ok(mut r) => {
                let s = if r.policy.force_failed_poison {
                    FAILED
                } else {
                    let v = input_abi::validate(&event);
                    if v != OK {
                        v
                    } else {
                        match r.idle_session(session) {
                            Ok(s) => {
                                if !s.accepting_tasks {
                                    CLOSED
                                } else if !live_window(s, event.window) {
                                    STALE
                                } else {
                                    if event.kind == input_abi::KIND_FOCUS {
                                        if event.value == input_abi::VALUE_PRESS {
                                            s.focus = Some(event.window);
                                        } else if s.focus == Some(event.window) {
                                            s.focus = None;
                                        }
                                    }
                                    if s.focus == Some(event.window) {
                                        delivered_event.flags |= input_abi::FLAG_FOCUSED;
                                    }
                                    prune_captures(s);
                                    let mut seen = Vec::new();
                                    if let Some(c) =
                                        s.captures.iter().find(|c| c.window == event.window)
                                    {
                                        for &cb in c.stack.iter().rev() {
                                            let Some(slot) =
                                                cb.slot.checked_sub(1).map(|i| i as usize)
                                            else {
                                                continue;
                                            };
                                            let Some(e) = s
                                                .input_callbacks
                                                .get(slot)
                                                .and_then(Option::as_ref)
                                            else {
                                                continue;
                                            };
                                            seen.push(cb);
                                            chain.push((e.value.0, e.value.1, true));
                                        }
                                    }
                                    for (i, entry) in s.input_callbacks.iter().enumerate() {
                                        if let Some(e) = entry {
                                            let handle = CallbackHandle {
                                                slot: i as u32 + 1,
                                                generation: e.generation,
                                            };
                                            if !seen.contains(&handle) {
                                                chain.push((e.value.0, e.value.1, false));
                                            }
                                        }
                                    }
                                    s.in_flight = true;
                                    OK
                                }
                            }
                            Err(e) => e,
                        }
                    }
                };
                if s != OK {
                    r.record(TraceOp::InputDispatch, s)
                } else {
                    s
                }
            }
            Err(TryLockError::WouldBlock) => BUSY,
            Err(TryLockError::Poisoned(_)) => FAILED,
        };
        if status != OK {
            return InputResult {
                status,
                handled: 0,
                delivered: 0,
            };
        }
        let (mut handled, mut delivered, mut failed) = (0u32, 0u32, false);
        for (callback, userdata, captured) in chain {
            let mut e = delivered_event;
            if captured {
                e.flags |= input_abi::FLAG_CAPTURED;
            }
            // SAFETY: In-flight fence protects callbacks outside the lock.
            let answer = unsafe { callback(userdata, e) };
            delivered += 1;
            match answer {
                input_abi::PASS => {}
                input_abi::HANDLED => {
                    handled = 1;
                    break;
                }
                _ => {
                    failed = true;
                    break;
                }
            }
        }
        let final_status = match self.state.lock() {
            Ok(mut r) => {
                let out = match r.session(session) {
                    Some(s) => {
                        s.in_flight = false;
                        if failed {
                            FAILED
                        } else {
                            OK
                        }
                    }
                    None => STALE,
                };
                r.record(TraceOp::InputDispatch, out)
            }
            Err(_) => FAILED,
        };
        InputResult {
            status: final_status,
            handled,
            delivered,
        }
    }
}

/// Summary produced by [`run_conformance_suite`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConformanceReport {
    pub checks_passed: usize,
}

/// Failure detail returned by [`run_conformance_suite`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConformanceFailure {
    pub check: &'static str,
    pub detail: String,
}

fn expect_eq<T: PartialEq + std::fmt::Debug>(
    check: &'static str,
    actual: T,
    expected: T,
) -> Result<(), ConformanceFailure> {
    if actual == expected {
        Ok(())
    } else {
        Err(ConformanceFailure {
            check,
            detail: format!("expected {expected:?}, got {actual:?}"),
        })
    }
}

#[derive(Clone)]
struct RecordingHandler {
    received: Vec<NormalizedInput>,
    panic_on_custom_kind: Option<u32>,
}

impl EventHandler for RecordingHandler {
    fn on_event(
        &mut self,
        _object: ObjectHandle,
        input: Result<NormalizedInput, SdkError>,
        _raw: Event,
    ) {
        if let Ok(ev) = input {
            if let NormalizedInput::Custom { kind, .. } = ev {
                if self.panic_on_custom_kind == Some(kind) {
                    panic!("intentional test panic inside FFI callback");
                }
            }
            self.received.push(ev);
        }
    }
}

/// Execute the full version-1 host ABI conformance suite against any `HostBackend`.
///
/// Works identically against both `FakeHost` (offline scaffold) and
/// `HostCoreBackend` (real `narwhal_host_core` C ABI).
pub fn run_conformance_suite<B: HostBackend>(
    backend: &B,
) -> Result<ConformanceReport, ConformanceFailure> {
    let mut checks_passed = 0usize;

    // 1. ABI version, struct size, and reserved field rejection.
    let mut bad_ver = abi_config();
    bad_ver.version = VERSION + 1;
    expect_eq(
        "abi_version_mismatch",
        HostSession::open_with_config(backend, bad_ver).err(),
        Some(SdkError::VersionMismatch),
    )?;
    let mut bad_size = abi_config();
    bad_size.size = 0;
    expect_eq(
        "abi_config_bad_size",
        HostSession::open_with_config(backend, bad_size).err(),
        Some(SdkError::Malformed),
    )?;
    let mut bad_reserved = abi_config();
    bad_reserved.reserved = 1;
    expect_eq(
        "abi_config_nonzero_reserved",
        HostSession::open_with_config(backend, bad_reserved).err(),
        Some(SdkError::Malformed),
    )?;
    checks_passed += 1;

    // 2. Valid session, cross-session isolation, null callback refusal, event validation.
    let session = HostSession::open(backend).map_err(|e| ConformanceFailure {
        check: "open_session",
        detail: e.to_string(),
    })?;
    let other = HostSession::open(backend).map_err(|e| ConformanceFailure {
        check: "open_other_session",
        detail: e.to_string(),
    })?;
    let obj = session.create_object().map_err(|e| ConformanceFailure {
        check: "create_object",
        detail: e.to_string(),
    })?;

    // Null callback refusal directly through raw backend contract.
    // SAFETY: Passing `None` tests null-callback rejection with no userdata dereference.
    let null_cb = unsafe { backend.callback_register(session.handle(), None, 0) };
    expect_eq("null_callback_refused", null_cb.status, MALFORMED)?;

    // Malformed event version / size / reserved / kind==0 rejection.
    let valid_ev = abi_event(obj, 100, 7).map_err(|e| ConformanceFailure {
        check: "build_valid_event",
        detail: e.to_string(),
    })?;
    let mut ev = valid_ev;
    ev.version = 0;
    expect_eq(
        "event_version_mismatch",
        session.dispatch_raw(ev),
        Err(SdkError::VersionMismatch),
    )?;
    ev = valid_ev;
    ev.size = 0;
    expect_eq(
        "event_bad_size",
        session.dispatch_raw(ev),
        Err(SdkError::Malformed),
    )?;
    ev = valid_ev;
    ev.reserved = 1;
    expect_eq(
        "event_nonzero_reserved",
        session.dispatch_raw(ev),
        Err(SdkError::Malformed),
    )?;
    ev = valid_ev;
    ev.kind = 0;
    expect_eq(
        "event_zero_kind",
        session.dispatch_raw(ev),
        Err(SdkError::Malformed),
    )?;

    // Cross-session object handle rejection.
    expect_eq(
        "cross_session_dispatch_rejected",
        other.dispatch_raw(valid_ev),
        Err(SdkError::Stale),
    )?;
    checks_passed += 1;

    // 3. Handler registration, normalized input delivery, and panic-free FFI boundary.
    let reg = session
        .register_handler(RecordingHandler {
            received: Vec::new(),
            panic_on_custom_kind: Some(999),
        })
        .map_err(|e| ConformanceFailure {
            check: "register_handler",
            detail: e.to_string(),
        })?;

    let pointer = NormalizedInput::PointerMove {
        x_q4: -120,
        y_q4: 340,
        modifiers: MOD_SHIFT,
    };
    let key = NormalizedInput::Key {
        key_code: 0x41,
        pressed: true,
        repeat: false,
        modifiers: MOD_CTRL,
    };
    expect_eq(
        "dispatch_pointer",
        session.dispatch_input(obj, pointer),
        Ok(()),
    )?;
    expect_eq("dispatch_key", session.dispatch_input(obj, key), Ok(()))?;

    // Trigger a Rust panic inside the handler — must NOT unwind across extern "C".
    expect_eq(
        "dispatch_panicking_handler",
        session.dispatch_input(
            obj,
            NormalizedInput::Custom {
                kind: 999,
                payload: 1,
            },
        ),
        Ok(()),
    )?;
    expect_eq("ffi_panic_caught", reg.caught_panics(), 1)?;
    let snap = reg.snapshot_handler();
    expect_eq("received_inputs", snap.received.as_slice(), &[pointer, key])?;
    checks_passed += 1;

    // 4. Cooperative scheduling: submit, budget pump FIFO, poll, cancel, release.
    let tick1 = NormalizedInput::ScheduledTick {
        tag: 1,
        sequence: 10,
    };
    let tick2 = NormalizedInput::ScheduledTick {
        tag: 1,
        sequence: 11,
    };
    let tick3 = NormalizedInput::ScheduledTick {
        tag: 1,
        sequence: 12,
    };
    let t1 = session
        .submit_input(obj, tick1)
        .map_err(|e| ConformanceFailure {
            check: "submit_task_1",
            detail: e.to_string(),
        })?;
    let t2 = session
        .submit_input(obj, tick2)
        .map_err(|e| ConformanceFailure {
            check: "submit_task_2",
            detail: e.to_string(),
        })?;
    let t3 = session
        .submit_input(obj, tick3)
        .map_err(|e| ConformanceFailure {
            check: "submit_task_3",
            detail: e.to_string(),
        })?;
    expect_eq("poll_queued", session.poll_task(t1), Ok(TaskState::Queued))?;
    expect_eq(
        "release_queued_busy",
        session.release_task(t1),
        Err(SdkError::Busy),
    )?;
    expect_eq("cancel_t2", session.cancel_task(t2), Ok(()))?;
    expect_eq("cancel_t2_idempotent", session.cancel_task(t2), Ok(()))?;
    expect_eq(
        "poll_cancelled",
        session.poll_task(t2),
        Ok(TaskState::Cancelled),
    )?;
    expect_eq(
        "pump_zero_malformed",
        session.pump_tasks(0),
        Err(SdkError::Malformed),
    )?;
    expect_eq("pump_budget_one", session.pump_tasks(1), Ok(1))?;
    expect_eq(
        "poll_completed",
        session.poll_task(t1),
        Ok(TaskState::Completed),
    )?;
    expect_eq(
        "cancel_completed_closed",
        session.cancel_task(t1),
        Err(SdkError::Closed),
    )?;
    expect_eq("pump_remaining", session.pump_tasks(8), Ok(1))?;
    let snap = reg.snapshot_handler();
    expect_eq(
        "fifo_scheduled_delivery",
        snap.received.as_slice(),
        &[pointer, key, tick1, tick3],
    )?;
    expect_eq("release_t1", session.release_task(t1), Ok(()))?;
    expect_eq("release_t2", session.release_task(t2), Ok(()))?;
    expect_eq("release_t3", session.release_task(t3), Ok(()))?;
    expect_eq(
        "poll_released_stale",
        session.poll_task(t1),
        Err(SdkError::Stale),
    )?;
    checks_passed += 1;

    // 5. Typed document/window scopes, forgery rejection, coalesced redraws, panic retention.
    let doc = session.create_document().map_err(|e| ConformanceFailure {
        check: "create_document",
        detail: e.to_string(),
    })?;
    let win = session.create_window(doc).map_err(|e| ConformanceFailure {
        check: "create_window",
        detail: e.to_string(),
    })?;

    // Forged object handle from window slot/generation must be rejected by generic dispatch.
    let forged_obj = ObjectHandle {
        slot: win.slot,
        generation: win.generation,
    };
    expect_eq(
        "forged_window_as_object_rejected",
        session.dispatch_input(forged_obj, tick1),
        Err(SdkError::Stale),
    )?;

    // Null redraw callback rejection.
    // SAFETY: Passing `None` tests null-callback rejection with no userdata dereference.
    let null_redraw = unsafe { backend.redraw_dispatch(session.handle(), win, None, 0) };
    expect_eq("null_redraw_refused", null_redraw.status, MALFORMED)?;

    // Coalesce multiple redraw requests into 1 delivery.
    for _ in 0..8 {
        expect_eq("redraw_request", session.request_redraw(win), Ok(()))?;
    }
    // Panicking redraw hook must NOT unwind and MUST preserve the pending redraw bit.
    let panic_res = session.dispatch_redraw(win, |_w| {
        panic!("intentional redraw hook panic");
    });
    expect_eq(
        "redraw_panic_returns_failed",
        panic_res,
        Err(SdkError::Failed),
    )?;
    // Subsequent healthy hook receives the preserved redraw request.
    let mut delivered_windows = Vec::new();
    let ok_res = session.dispatch_redraw(win, |w| {
        delivered_windows.push(w);
        Ok(())
    });
    expect_eq("redraw_retry_delivered", ok_res, Ok(true))?;
    expect_eq(
        "redraw_window_matches",
        delivered_windows.as_slice(),
        &[win],
    )?;
    expect_eq(
        "redraw_cleared_after_delivery",
        session.dispatch_redraw(win, |_| Ok(())),
        Ok(false),
    )?;

    // Document invalidation cascades atomically to child window.
    expect_eq(
        "document_invalidate_cascades",
        session.invalidate_document(doc),
        Ok(()),
    )?;
    expect_eq(
        "window_stale_after_doc_invalidate",
        session.request_redraw(win),
        Err(SdkError::Stale),
    )?;
    checks_passed += 1;

    // 6. Object invalidation cancels queued task & slot reuse rejects old generation.
    let pending_task = session
        .submit_input(obj, tick1)
        .map_err(|e| ConformanceFailure {
            check: "submit_pending_before_invalidate",
            detail: e.to_string(),
        })?;
    expect_eq("object_invalidate", session.invalidate_object(obj), Ok(()))?;
    expect_eq(
        "queued_task_cancelled_by_invalidate",
        session.poll_task(pending_task),
        Ok(TaskState::Cancelled),
    )?;
    expect_eq(
        "release_cancelled_task",
        session.release_task(pending_task),
        Ok(()),
    )?;
    let replacement = session.create_object().map_err(|e| ConformanceFailure {
        check: "create_replacement_object",
        detail: e.to_string(),
    })?;
    expect_eq("slot_reused", replacement.slot, obj.slot)?;
    if replacement.generation == obj.generation {
        return Err(ConformanceFailure {
            check: "generation_monotonic",
            detail: "reused slot kept identical generation".to_string(),
        });
    }
    expect_eq(
        "stale_old_object_rejected",
        session.dispatch_input(obj, tick1),
        Err(SdkError::Stale),
    )?;
    checks_passed += 1;

    // 7. Native input registration, capture, panic containment, re-registration, teardown.
    #[derive(Clone)]
    struct ConsoleInputHandler {
        seen: Vec<(u32, u32)>,
        panic_on_code: u32,
        consume_code: u32,
    }
    impl InputHandler for ConsoleInputHandler {
        fn on_input(&mut self, event: InputEvent) -> InputDisposition {
            self.seen.push((event.code, event.flags));
            if event.code == self.panic_on_code {
                panic!("simulated native input handler panic");
            }
            if event.code == self.consume_code {
                InputDisposition::Handled
            } else {
                InputDisposition::Pass
            }
        }
    }
    let input_doc = session.create_document().map_err(|e| ConformanceFailure {
        check: "input_create_doc",
        detail: e.to_string(),
    })?;
    let input_win = session
        .create_window(input_doc)
        .map_err(|e| ConformanceFailure {
            check: "input_create_window",
            detail: e.to_string(),
        })?;
    let input_reg = session
        .register_input_handler(ConsoleInputHandler {
            seen: Vec::new(),
            panic_on_code: input_abi::KEY_F24,
            consume_code: input_abi::KEY_ENTER,
        })
        .map_err(|e| ConformanceFailure {
            check: "input_register_handler",
            detail: e.to_string(),
        })?;
    expect_eq("input_capture", input_reg.capture(input_win), Ok(()))?;
    let enter_ev = abi_input_key(
        input_win,
        input_abi::VALUE_PRESS,
        input_abi::KEY_ENTER,
        input_abi::MOD_SHIFT,
        "",
    )
    .map_err(|e| ConformanceFailure {
        check: "abi_input_key_enter",
        detail: e.to_string(),
    })?;
    let enter_res = session
        .dispatch_native_input(enter_ev)
        .map_err(|e| ConformanceFailure {
            check: "dispatch_native_input_enter",
            detail: e.to_string(),
        })?;
    expect_eq(
        "native_input_handled",
        (enter_res.handled, enter_res.delivered),
        (1, 1),
    )?;
    let panic_ev = abi_input_key(input_win, input_abi::VALUE_PRESS, input_abi::KEY_F24, 0, "")
        .map_err(|e| ConformanceFailure {
            check: "abi_input_key_panic",
            detail: e.to_string(),
        })?;
    let panic_res = session
        .dispatch_native_input(panic_ev)
        .map_err(|e| ConformanceFailure {
            check: "dispatch_native_input_panic",
            detail: e.to_string(),
        })?;
    expect_eq("native_input_panic_not_consumed", panic_res.handled, 0)?;
    expect_eq("native_input_panic_counted", input_reg.caught_panics(), 1)?;
    let old_input_handle = input_reg.handle();
    let recovered_input = input_reg
        .unregister()
        .map_err(|(_, e)| ConformanceFailure {
            check: "unregister_input_handler",
            detail: e.to_string(),
        })?;
    expect_eq("recovered_input_seen", recovered_input.seen.len(), 2)?;
    expect_eq(
        "double_input_unregister_stale",
        backend.input_unregister(session.handle(), old_input_handle),
        STALE,
    )?;
    expect_eq(
        "invalidate_input_doc",
        session.invalidate_document(input_doc),
        Ok(()),
    )?;
    checks_passed += 1;

    // 8. Ordered teardown: unregister -> close_tasks -> destroy.
    let recovered = reg.unregister().map_err(|(_, e)| ConformanceFailure {
        check: "unregister_handler",
        detail: e.to_string(),
    })?;
    expect_eq("recovered_handler_count", recovered.received.len(), 4)?;
    expect_eq("close_tasks", session.close_tasks(), Ok(()))?;
    expect_eq(
        "submit_after_close_rejected",
        session.submit_input(replacement, tick1),
        Err(SdkError::Closed),
    )?;
    session
        .close_and_destroy()
        .map_err(|(_, e)| ConformanceFailure {
            check: "close_and_destroy_session",
            detail: e.to_string(),
        })?;
    other
        .close_and_destroy()
        .map_err(|(_, e)| ConformanceFailure {
            check: "close_and_destroy_other",
            detail: e.to_string(),
        })?;
    checks_passed += 1;

    // 8. Reentrant pump watermark barrier and BUSY drain fence.
    {
        struct PumpReentryCtx<'a, B: HostBackend> {
            backend: &'a B,
            session: SessionHandle,
            object: ObjectHandle,
            task: TaskHandle,
            followup_event: Event,
            statuses: [i32; 7],
            polled_state: u32,
            followup: TaskHandle,
            entered: bool,
        }
        unsafe extern "C" fn pump_reentry_cb<B: HostBackend>(userdata: usize, _event: Event) {
            let ctx = unsafe { &mut *(userdata as *mut PumpReentryCtx<'_, B>) };
            if ctx.entered {
                return;
            }
            ctx.entered = true;
            let poll = ctx.backend.task_poll(ctx.session, ctx.task);
            ctx.polled_state = poll.state;
            let submitted = ctx.backend.task_submit(ctx.session, ctx.followup_event);
            ctx.followup = submitted.handle;
            ctx.statuses = [
                poll.status,
                ctx.backend.task_cancel(ctx.session, ctx.task),
                ctx.backend.task_release(ctx.session, ctx.task),
                ctx.backend.tasks_close(ctx.session),
                ctx.backend.object_invalidate(ctx.session, ctx.object),
                ctx.backend.tasks_pump(ctx.session, 1).status,
                submitted.status,
            ];
        }

        let s = HostSession::open(backend).map_err(|e| ConformanceFailure {
            check: "reentry_open_session",
            detail: e.to_string(),
        })?;
        let obj = s.create_object().map_err(|e| ConformanceFailure {
            check: "reentry_create_object",
            detail: e.to_string(),
        })?;
        let first_ev = abi_event(obj, 101, 1).map_err(|e| ConformanceFailure {
            check: "reentry_first_event",
            detail: e.to_string(),
        })?;
        let followup_ev = abi_event(obj, 101, 2).map_err(|e| ConformanceFailure {
            check: "reentry_followup_event",
            detail: e.to_string(),
        })?;
        let t = s.submit_raw(first_ev).map_err(|e| ConformanceFailure {
            check: "reentry_submit_first",
            detail: e.to_string(),
        })?;
        let mut ctx = PumpReentryCtx {
            backend,
            session: s.handle(),
            object: obj,
            task: t,
            followup_event: followup_ev,
            statuses: [0; 7],
            polled_state: 0,
            followup: TaskHandle::default(),
            entered: false,
        };
        let cb = unsafe {
            backend.callback_register(
                s.handle(),
                Some(pump_reentry_cb::<B>),
                (&mut ctx as *mut PumpReentryCtx<'_, B>) as usize,
            )
        };
        expect_eq("reentry_cb_register", cb.status, OK)?;
        // Pump with budget 64: follow-up submitted during delivery MUST wait for next pump.
        expect_eq("reentry_pump_watermark", s.pump_tasks(64), Ok(1))?;
        expect_eq("reentry_polled_running", ctx.polled_state, RUNNING)?;
        expect_eq(
            "reentry_busy_fence_and_submit",
            ctx.statuses,
            [OK, BUSY, BUSY, BUSY, BUSY, BUSY, OK],
        )?;
        expect_eq(
            "reentry_followup_still_queued",
            s.poll_task(ctx.followup),
            Ok(TaskState::Queued),
        )?;
        expect_eq("reentry_pump_followup", s.pump_tasks(1), Ok(1))?;
        expect_eq(
            "reentry_followup_completed",
            s.poll_task(ctx.followup),
            Ok(TaskState::Completed),
        )?;
        expect_eq(
            "reentry_cb_unregister",
            backend.callback_unregister(s.handle(), cb.handle),
            OK,
        )?;
        expect_eq("reentry_release_first", s.release_task(t), Ok(()))?;
        expect_eq(
            "reentry_release_followup",
            s.release_task(ctx.followup),
            Ok(()),
        )?;
        s.close_and_destroy().map_err(|(_, e)| ConformanceFailure {
            check: "reentry_close_and_destroy",
            detail: e.to_string(),
        })?;
    }
    checks_passed += 1;

    // 9. Redraw resubmission during delivery and BUSY fence enforcement.
    {
        let s = HostSession::open(backend).map_err(|e| ConformanceFailure {
            check: "redraw_reentry_open",
            detail: e.to_string(),
        })?;
        let doc = s.create_document().map_err(|e| ConformanceFailure {
            check: "redraw_reentry_doc",
            detail: e.to_string(),
        })?;
        let win = s.create_window(doc).map_err(|e| ConformanceFailure {
            check: "redraw_reentry_win",
            detail: e.to_string(),
        })?;
        expect_eq("redraw_reentry_req_initial", s.request_redraw(win), Ok(()))?;
        let mut busy_checks = Vec::new();
        let delivered = s.dispatch_redraw(win, |w| {
            busy_checks.push(s.invalidate_window(w));
            busy_checks.push(s.invalidate_document(doc));
            busy_checks.push(s.close_tasks());
            busy_checks.push(s.dispatch_redraw(w, |_| Ok(())).map(|_| ()));
            // New redraw request accepted during delivery survives into next dispatch.
            s.request_redraw(w)
        });
        expect_eq("redraw_reentry_first_delivered", delivered, Ok(true))?;
        expect_eq(
            "redraw_reentry_busy_checks",
            busy_checks,
            vec![
                Err(SdkError::Busy),
                Err(SdkError::Busy),
                Err(SdkError::Busy),
                Err(SdkError::Busy),
            ],
        )?;
        expect_eq(
            "redraw_reentry_resubmitted_delivered",
            s.dispatch_redraw(win, |_| Ok(())),
            Ok(true),
        )?;
        expect_eq(
            "redraw_reentry_drained",
            s.dispatch_redraw(win, |_| Ok(())),
            Ok(false),
        )?;
        s.close_and_destroy().map_err(|(_, e)| ConformanceFailure {
            check: "redraw_reentry_close_and_destroy",
            detail: e.to_string(),
        })?;
    }
    checks_passed += 1;

    // 10. Primary-window close / teardown lifecycle & post-teardown isolation.
    {
        let s = HostSession::open(backend).map_err(|e| ConformanceFailure {
            check: "teardown_open",
            detail: e.to_string(),
        })?;
        let raw_session = s.handle();
        let obj = s.create_object().map_err(|e| ConformanceFailure {
            check: "teardown_obj",
            detail: e.to_string(),
        })?;
        let doc = s.create_document().map_err(|e| ConformanceFailure {
            check: "teardown_doc",
            detail: e.to_string(),
        })?;
        let win_a = s.create_window(doc).map_err(|e| ConformanceFailure {
            check: "teardown_win_a",
            detail: e.to_string(),
        })?;
        let win_b = s.create_window(doc).map_err(|e| ConformanceFailure {
            check: "teardown_win_b",
            detail: e.to_string(),
        })?;
        expect_eq("teardown_req_a", s.request_redraw(win_a), Ok(()))?;
        expect_eq("teardown_req_b", s.request_redraw(win_b), Ok(()))?;
        // Invalidating win_a leaves sibling win_b and its pending redraw intact.
        expect_eq("teardown_invalidate_a", s.invalidate_window(win_a), Ok(()))?;
        expect_eq(
            "teardown_win_a_stale",
            s.request_redraw(win_a),
            Err(SdkError::Stale),
        )?;
        expect_eq(
            "teardown_win_b_still_live",
            s.dispatch_redraw(win_b, |_| Ok(())),
            Ok(true),
        )?;
        // Queue a task and pending redraw, then close via invalidation + close_tasks.
        let queued = s.submit_input(obj, tick1).map_err(|e| ConformanceFailure {
            check: "teardown_submit_queued",
            detail: e.to_string(),
        })?;
        expect_eq("teardown_req_b_again", s.request_redraw(win_b), Ok(()))?;
        expect_eq("teardown_invalidate_obj", s.invalidate_object(obj), Ok(()))?;
        expect_eq(
            "teardown_task_cancelled_in_close",
            s.poll_task(queued),
            Ok(TaskState::Cancelled),
        )?;
        expect_eq(
            "teardown_invalidate_doc",
            s.invalidate_document(doc),
            Ok(()),
        )?;
        expect_eq(
            "teardown_win_b_cascaded",
            s.dispatch_redraw(win_b, |_| Ok(())),
            Err(SdkError::Stale),
        )?;
        expect_eq("teardown_close_first", s.close_tasks(), Ok(()))?;
        expect_eq("teardown_close_idempotent", s.close_tasks(), Ok(()))?;
        expect_eq(
            "teardown_closed_doc_create",
            s.create_document(),
            Err(SdkError::Closed),
        )?;
        s.close_and_destroy().map_err(|(_, e)| ConformanceFailure {
            check: "teardown_close_and_destroy",
            detail: e.to_string(),
        })?;
        expect_eq(
            "teardown_post_destroy_poll_stale",
            backend.task_poll(raw_session, queued).status,
            STALE,
        )?;
        expect_eq(
            "teardown_post_destroy_pump_stale",
            backend.tasks_pump(raw_session, 1).status,
            STALE,
        )?;
        expect_eq(
            "teardown_post_destroy_redraw_stale",
            backend.redraw_request(raw_session, win_b),
            STALE,
        )?;
    }
    checks_passed += 1;

    Ok(ConformanceReport { checks_passed })
}
