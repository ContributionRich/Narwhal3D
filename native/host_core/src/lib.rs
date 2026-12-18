//! Portable host lifetime registry; no Blender addresses enter this crate.
use std::sync::{Mutex, TryLockError};

pub const VERSION: u32 = 1;
pub const OK: i32 = 0;
pub const MALFORMED: i32 = 1;
pub const VERSION_MISMATCH: i32 = 2;
pub const CAPACITY: i32 = 3;
pub const STALE: i32 = 4;
pub const BUSY: i32 = 5;
pub const FAILED: i32 = 6;
const SESSIONS: usize = 16;
const CALLBACKS: usize = 32;
const OBJECTS: usize = 64;

macro_rules! handle {
    ($name:ident) => {
        #[repr(C)]
        #[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
        pub struct $name {
            pub slot: u32,
            pub generation: u32,
        }
    };
}
handle!(SessionHandle);
handle!(ObjectHandle);
handle!(CallbackHandle);
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Config {
    pub version: u32,
    pub size: u32,
    pub reserved: u64,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Event {
    pub version: u32,
    pub size: u32,
    pub object: ObjectHandle,
    pub kind: u32,
    pub reserved: u32,
    pub payload: u64,
}
/// Must not unwind, retain borrowed host data, or block awaiting registry access.
pub type Callback = unsafe extern "C" fn(usize, Event);
struct Entry<T> {
    generation: u32,
    value: T,
}
#[derive(Clone, Copy)]
enum HostObject {
    Generic,
    Document,
    Window {
        document: services::DocumentHandle,
        redraw: bool,
    },
}
struct Session {
    objects: Vec<Option<Entry<HostObject>>>,
    callbacks: Vec<Option<Entry<(Callback, usize)>>>,
    in_flight: bool,
    tasks: Vec<Option<Entry<scheduler::Task>>>,
    accepting_tasks: bool,
    input_callbacks: Vec<Option<Entry<(input::InputCallback, usize)>>>,
    captures: Vec<input::Capture>,
    focus: Option<services::WindowHandle>,
    timers: Vec<Option<Entry<timers::Timer>>>,
}
struct Registry {
    next: u32,
    sessions: Vec<Option<Entry<Session>>>,
}
static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    next: 1,
    sessions: Vec::new(),
});
fn locked(f: impl FnOnce(&mut Registry) -> i32) -> i32 {
    match REGISTRY.try_lock() {
        Ok(mut r) => f(&mut r),
        Err(TryLockError::WouldBlock) => BUSY,
        Err(TryLockError::Poisoned(_)) => FAILED,
    }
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
    if slot == limit {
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
impl Registry {
    fn generation(&mut self) -> Option<u32> {
        let n = self.next;
        self.next = n.checked_add(1)?; // Never wrap: old handles must never revive.
        Some(n)
    }
    fn session(&mut self, h: SessionHandle) -> Option<&mut Session> {
        get(&mut self.sessions, h.slot, h.generation)
    }
    fn idle_session(&mut self, h: SessionHandle) -> Result<&mut Session, i32> {
        let s = self.session(h).ok_or(STALE)?;
        if s.in_flight {
            return Err(BUSY);
        }
        Ok(s)
    }
}
macro_rules! result {
    ($name:ident, $handle:ident) => {
        #[repr(C)]
        pub struct $name {
            pub status: i32,
            pub handle: $handle,
        }
    };
}
result!(SessionResult, SessionHandle);
result!(ObjectResult, ObjectHandle);
result!(CallbackResult, CallbackHandle);

pub mod input;
pub mod scene;
pub mod scheduler;
pub mod services;
pub mod startup;
pub mod timers;
#[no_mangle]
pub extern "C" fn nh_session_create(c: Config) -> SessionResult {
    let mut handle = SessionHandle::default();
    let status = locked(|r| {
        if c.version != VERSION {
            return VERSION_MISMATCH;
        }
        if c.size != std::mem::size_of::<Config>() as u32 || c.reserved != 0 {
            return MALFORMED;
        }
        let Some(generation) = r.generation() else {
            return CAPACITY;
        };
        let s = Session {
            objects: Vec::new(),
            callbacks: Vec::new(),
            in_flight: false,
            tasks: Vec::new(),
            accepting_tasks: true,
            input_callbacks: Vec::new(),
            captures: Vec::new(),
            focus: None,
            timers: Vec::new(),
        };
        let Some(slot) = insert(&mut r.sessions, SESSIONS, generation, s) else {
            return CAPACITY;
        };
        handle = SessionHandle { slot, generation };
        OK
    });
    SessionResult { status, handle }
}
#[no_mangle]
pub extern "C" fn nh_session_destroy(h: SessionHandle) -> i32 {
    locked(|r| {
        if let Err(status) = r.idle_session(h) {
            return status;
        }
        r.sessions[h.slot as usize - 1] = None;
        OK
    })
}
#[no_mangle]
pub extern "C" fn nh_object_create(h: SessionHandle) -> ObjectResult {
    let mut handle = ObjectHandle::default();
    let status = locked(|r| {
        let Some(generation) = r.generation() else {
            return CAPACITY;
        };
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(status) => return status,
        };
        let Some(slot) = insert(&mut s.objects, OBJECTS, generation, HostObject::Generic) else {
            return CAPACITY;
        };
        handle = ObjectHandle { slot, generation };
        OK
    });
    ObjectResult { status, handle }
}
#[no_mangle]
pub extern "C" fn nh_object_invalidate(h: SessionHandle, object: ObjectHandle) -> i32 {
    locked(|r| {
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(status) => return status,
        };
        if !matches!(
            get(&mut s.objects, object.slot, object.generation),
            Some(HostObject::Generic)
        ) {
            return STALE;
        }
        s.objects[object.slot as usize - 1] = None;
        scheduler::invalidate(s, object);
        OK
    })
}
/// # Safety
/// Callback code and its userdata must remain valid until successful unregister or
/// session destruction. The callback must not unwind across the C ABI.
#[no_mangle]
pub unsafe extern "C" fn nh_callback_register(
    h: SessionHandle,
    callback: Option<Callback>,
    userdata: usize,
) -> CallbackResult {
    let mut handle = CallbackHandle::default();
    let status = locked(|r| {
        let Some(callback) = callback else {
            return MALFORMED;
        };
        let Some(generation) = r.generation() else {
            return CAPACITY;
        };
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(status) => return status,
        };
        let Some(slot) = insert(
            &mut s.callbacks,
            CALLBACKS,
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
#[no_mangle]
pub extern "C" fn nh_callback_unregister(h: SessionHandle, callback: CallbackHandle) -> i32 {
    locked(|r| {
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(status) => return status,
        };
        if get(&mut s.callbacks, callback.slot, callback.generation).is_none() {
            return STALE;
        }
        s.callbacks[callback.slot as usize - 1] = None;
        OK
    })
}
#[no_mangle]
pub extern "C" fn nh_dispatch(h: SessionHandle, event: Event) -> i32 {
    let mut snapshot = [None; CALLBACKS];
    let status = locked(|r| {
        if event.version != VERSION {
            return VERSION_MISMATCH;
        }
        if event.size != std::mem::size_of::<Event>() as u32
            || event.reserved != 0
            || event.kind == 0
        {
            return MALFORMED;
        }
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(status) => return status,
        };
        if !matches!(
            get(&mut s.objects, event.object.slot, event.object.generation),
            Some(HostObject::Generic)
        ) {
            return STALE;
        }
        for (dest, source) in snapshot.iter_mut().zip(&s.callbacks) {
            *dest = source.as_ref().map(|e| e.value);
        }
        s.in_flight = true;
        OK
    });
    if status != OK {
        return status;
    }
    for (callback, userdata) in snapshot.into_iter().flatten() {
        // The in-flight fence prevents unregister/destroy from releasing these.
        // No registry lock is held while executing host code.
        unsafe { callback(userdata, event) };
    }
    // Completion must not leave the fence set on transient lock contention.
    // Only short internal operations hold this lock; never host callbacks.
    match REGISTRY.lock() {
        Ok(mut r) => match r.session(h) {
            Some(s) => {
                s.in_flight = false;
                OK
            }
            None => STALE,
        },
        Err(_) => FAILED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ENTERED: AtomicUsize = AtomicUsize::new(0);
    static RELEASE: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn blocking(_: usize, _: Event) {
        if ENTERED.fetch_add(1, Ordering::SeqCst) != 0 {
            return;
        }
        while RELEASE.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
    }
    struct Reentrant {
        own: SessionHandle,
        other: SessionHandle,
        callback: CallbackHandle,
        results: Mutex<Vec<i32>>,
    }
    unsafe extern "C" fn reentrant(data: usize, e: Event) {
        // Test owns this context through synchronous dispatch and unregister.
        let ctx = unsafe { &*(data as *const Reentrant) };
        let other_object = nh_object_create(ctx.other);
        let results = vec![
            other_object.status,
            nh_dispatch(ctx.other, event(other_object.handle)),
            nh_object_invalidate(ctx.other, other_object.handle),
            nh_object_create(ctx.own).status,
            unsafe { nh_callback_register(ctx.own, Some(callback), 7) }.status,
            nh_object_invalidate(ctx.own, e.object),
            nh_callback_unregister(ctx.own, ctx.callback),
            nh_session_destroy(ctx.own),
        ];
        *ctx.results.lock().unwrap() = results;
    }
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    fn config() -> Config {
        Config {
            version: VERSION,
            size: 16,
            reserved: 0,
        }
    }
    fn event(object: ObjectHandle) -> Event {
        Event {
            version: VERSION,
            size: 32,
            object,
            kind: 1,
            reserved: 0,
            payload: 42,
        }
    }
    unsafe extern "C" fn callback(data: usize, e: Event) {
        assert_eq!(data, 7);
        assert_eq!(e.payload, 42);
        CALLS.fetch_add(1, Ordering::SeqCst);
        assert_eq!(nh_session_destroy(SessionHandle::default()), STALE);
    }
    #[test]
    fn contract() {
        assert_eq!(std::mem::size_of::<Config>(), 16);
        assert_eq!(std::mem::size_of::<Event>(), 32);
        let mut c = config();
        c.version = 9;
        assert_eq!(nh_session_create(c).status, VERSION_MISMATCH);
        c = config();
        c.size = 0;
        assert_eq!(nh_session_create(c).status, MALFORMED);
        c = config();
        c.reserved = 1;
        assert_eq!(nh_session_create(c).status, MALFORMED);
        let a = nh_session_create(config()).handle;
        let b = nh_session_create(config()).handle;
        let object = nh_object_create(a).handle;
        assert_eq!(nh_dispatch(b, event(object)), STALE);
        let mut e = event(object);
        e.version = 0;
        assert_eq!(nh_dispatch(a, e), VERSION_MISMATCH);
        e = event(object);
        e.reserved = 1;
        assert_eq!(nh_dispatch(a, e), MALFORMED);
        e = event(object);
        e.size = 0;
        assert_eq!(nh_dispatch(a, e), MALFORMED);
        assert_eq!(
            unsafe { nh_callback_register(a, None, 0) }.status,
            MALFORMED
        );
        let cb = unsafe { nh_callback_register(a, Some(callback), 7) }.handle;
        assert_eq!(nh_callback_unregister(b, cb), STALE);
        assert_eq!(nh_dispatch(a, event(object)), OK);
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(nh_callback_unregister(a, cb), OK);
        assert_eq!(nh_callback_unregister(a, cb), STALE);
        assert_eq!(nh_dispatch(a, event(object)), OK);
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(nh_object_invalidate(a, object), OK);
        let replacement = nh_object_create(a).handle;
        let blocking_cb = unsafe { nh_callback_register(a, Some(blocking), 0) }.handle;
        let worker = std::thread::spawn(move || nh_dispatch(a, event(replacement)));
        while ENTERED.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        let unregister = nh_callback_unregister(a, blocking_cb);
        let destroy = nh_session_destroy(a);
        let invalidate = nh_object_invalidate(a, replacement);
        let redispatch = nh_dispatch(a, event(replacement));
        let other = nh_object_create(b);
        let other_dispatch = nh_dispatch(b, event(other.handle));
        RELEASE.store(1, Ordering::SeqCst);
        let finished = worker.join().unwrap();
        assert_eq!(unregister, BUSY);
        assert_eq!(destroy, BUSY);
        assert_eq!(invalidate, BUSY);
        assert_eq!(redispatch, BUSY);
        assert_eq!(other.status, OK);
        assert_eq!(other_dispatch, OK);
        assert_eq!(nh_object_invalidate(b, other.handle), OK);
        assert_eq!(finished, OK);
        assert_eq!(nh_callback_unregister(a, blocking_cb), OK);
        assert_eq!(replacement.slot, object.slot);
        assert_ne!(replacement.generation, object.generation);
        assert_eq!(nh_dispatch(a, event(object)), STALE);
        let mut ctx = Reentrant {
            own: a,
            other: b,
            callback: CallbackHandle::default(),
            results: Mutex::new(Vec::new()),
        };
        let registered = unsafe {
            nh_callback_register(a, Some(reentrant), (&ctx as *const Reentrant) as usize)
        };
        assert_eq!(registered.status, OK);
        ctx.callback = registered.handle;
        assert_eq!(nh_dispatch(a, event(replacement)), OK);
        assert_eq!(
            *ctx.results.lock().unwrap(),
            vec![OK, OK, OK, BUSY, BUSY, BUSY, BUSY, BUSY]
        );
        assert_eq!(nh_callback_unregister(a, ctx.callback), OK);
        assert_eq!(nh_dispatch(a, event(replacement)), OK);
        for _ in 1..OBJECTS {
            assert_eq!(nh_object_create(a).status, OK);
        }
        assert_eq!(nh_object_create(a).status, CAPACITY);
        for _ in 0..CALLBACKS {
            assert_eq!(
                unsafe { nh_callback_register(a, Some(callback), 7) }.status,
                OK
            );
        }
        assert_eq!(
            unsafe { nh_callback_register(a, Some(callback), 7) }.status,
            CAPACITY
        );
        assert_eq!(nh_session_destroy(a), OK);
        assert_eq!(nh_dispatch(a, event(replacement)), STALE);
        let fresh = nh_session_create(config()).handle;
        assert_eq!(fresh.slot, a.slot);
        assert_ne!(fresh.generation, a.generation);
        assert_eq!(nh_session_destroy(a), STALE);
        let mut sessions = vec![fresh, b];
        for _ in 2..SESSIONS {
            let s = nh_session_create(config());
            assert_eq!(s.status, OK);
            sessions.push(s.handle);
        }
        assert_eq!(nh_session_create(config()).status, CAPACITY);
        for s in sessions {
            assert_eq!(nh_session_destroy(s), OK);
        }
    }
}
