//! In-process host hooks (R1-R3). The patched runtime loads this library itself at
//! startup and calls `narwhal_ui_core_host_attach` with its services table: input
//! events (with the area/region under the pointer), clipboard text and repeating
//! timers then reach Rust directly, with no Python on the path.
//!
//! The ABI mirrors `native/host_core/include/host_core.h` (`NhHostApi`,
//! `NhInputEvent`, `NhTimerHandle`); layout tests pin it. This crate does not link
//! host_core: the host owns those symbols, and a second copy here would shadow them.
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Mutex;

pub const OK: i32 = 0;
pub const MALFORMED: i32 = 1;
pub const VERSION_MISMATCH: i32 = 2;
pub const CAPACITY: i32 = 3;
pub const STALE: i32 = 4;
pub const CLOSED: i32 = 7;
/// No host attached (the library was loaded by something other than the runtime).
pub const DETACHED: i32 = -1;
pub const HOST_API_VERSION: u32 = 2;
pub const CLIPBOARD_SYSTEM: u32 = 0;
pub const CLIPBOARD_PRIMARY: u32 = 1;
pub const CLIPBOARD_LIMIT: u32 = 16 * 1024 * 1024;
pub const TIMER_CONTINUE: u32 = 0;
pub const TIMER_STOP: u32 = 1;
pub const PASS: u32 = 0;
pub const HANDLED: u32 = 1;
pub const KIND_KEY: u32 = 1;
pub const KIND_BUTTON: u32 = 2;
pub const KIND_MOTION: u32 = 3;
pub const VALUE_PRESS: u32 = 1;
pub const VALUE_RELEASE: u32 = 2;
pub const VALUE_DOUBLE: u32 = 4;
pub const MOD_SHIFT: u32 = 1;
pub const MOD_CTRL: u32 = 2;
pub const MOD_ALT: u32 = 4;
pub const MOD_META: u32 = 8;
/// `NH_KEY_F1`; F-keys are consecutive.
pub const KEY_F1: u32 = 0x110;
pub const AREA_VIEW3D: u32 = 1;
pub const AREA_INFO: u32 = 2;
pub const REGION_NONE: u32 = 0;
pub const REGION_MAIN: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Handle {
    pub slot: u32,
    pub generation: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct InputEvent {
    pub version: u32,
    pub size: u32,
    pub window: Handle,
    pub kind: u32,
    pub value: u32,
    pub code: u32,
    pub host_code: u32,
    pub modifiers: u32,
    pub flags: u32,
    pub x: i32,
    pub y: i32,
    pub text_len: u32,
    pub text: [u8; 8],
    pub area: u32,
    pub area_index: u32,
    pub region: u32,
    pub region_x: i32,
    pub region_y: i32,
    pub region_width: u32,
    pub region_height: u32,
    pub reserved: u32,
}

/// R4: what the host asks a paint-time region source for (`NhRegionPaintRequest`).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct RegionPaintRequest {
    pub version: u32,
    pub size: u32,
    pub area: u32,
    pub area_index: u32,
    pub region: u32,
    pub width: u32,
    pub height: u32,
    pub reserved: u32,
}

pub type RegionPaintCallback =
    unsafe extern "C" fn(usize, *const RegionPaintRequest, *mut *const u8, *mut usize) -> i32;

pub type InputCallback = unsafe extern "C" fn(usize, InputEvent) -> u32;
pub type TimerCallback = unsafe extern "C" fn(usize, Handle, u64) -> u32;

#[repr(C)]
pub struct HostApi {
    pub version: u32,
    pub size: u32,
    pub input_register: Option<unsafe extern "C" fn(InputCallback, usize, *mut Handle) -> i32>,
    pub input_unregister: Option<unsafe extern "C" fn(Handle) -> i32>,
    pub input_capture: Option<unsafe extern "C" fn(Handle) -> i32>,
    pub input_release: Option<unsafe extern "C" fn(Handle) -> i32>,
    pub clipboard_get: Option<unsafe extern "C" fn(u32, *mut u8, u32, *mut u32) -> i32>,
    pub clipboard_set: Option<unsafe extern "C" fn(u32, *const u8, u32) -> i32>,
    pub timer_schedule: Option<unsafe extern "C" fn(u32, TimerCallback, usize, *mut Handle) -> i32>,
    pub timer_cancel: Option<unsafe extern "C" fn(Handle) -> i32>,
    pub redraw_request: Option<unsafe extern "C" fn() -> i32>,
    pub region_painter_set: Option<unsafe extern "C" fn(Option<RegionPaintCallback>, usize) -> i32>,
}

static API: AtomicPtr<HostApi> = AtomicPtr::new(std::ptr::null_mut());
static RECEIVER: Mutex<Option<Handle>> = Mutex::new(None);

/// A Rust consumer of host input. Returns true when it handled (consumed) the event.
pub type Consumer = fn(&InputEvent) -> bool;
static CONSUMERS: Mutex<Vec<Consumer>> = Mutex::new(Vec::new());

/// A Rust producer of one region's pixels, built at paint time from Rust state: an
/// encoded draw list authored for exactly `width` x `height`, or None to paint nothing.
pub type RegionPainter = fn(&RegionPaintRequest) -> Option<Vec<u8>>;
static PAINTERS: Mutex<Vec<(u32, u32, RegionPainter)>> = Mutex::new(Vec::new());
/// The list handed to the host last; it must outlive the host's paint of it.
static PAINTED: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// Registers `painter` for every region of kind `region` in areas of kind `area`
/// (`AREA_*`/`REGION_*`); one painter per pair, the latest registration wins.
pub fn set_region_painter(area: u32, region: u32, painter: RegionPainter) {
    let mut list = PAINTERS.lock().unwrap_or_else(|p| p.into_inner());
    list.retain(|(a, r, _)| (*a, *r) != (area, region));
    list.push((area, region, painter));
}

/// The draw list for `request`, or an empty list (paint nothing).
pub fn paint_region(request: &RegionPaintRequest) -> Vec<u8> {
    let painter = PAINTERS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .find(|(a, r, _)| (*a, *r) == (request.area, request.region))
        .map(|(_, _, p)| *p);
    painter.and_then(|p| p(request)).unwrap_or_default()
}

unsafe extern "C" fn route_paint(
    _: usize,
    request: *const RegionPaintRequest,
    bytes: *mut *const u8,
    len: *mut usize,
) -> i32 {
    if bytes.is_null() || len.is_null() {
        return MALFORMED;
    }
    unsafe {
        *bytes = std::ptr::null();
        *len = 0;
    }
    let Some(request) = (unsafe { request.as_ref() }) else {
        return MALFORMED;
    };
    if request.size as usize != std::mem::size_of::<RegionPaintRequest>() {
        return MALFORMED;
    }
    // Never unwind into the host; a panicking painter paints nothing.
    let Ok(list) = std::panic::catch_unwind(|| paint_region(request)) else {
        return OK;
    };
    let mut painted = PAINTED.lock().unwrap_or_else(|p| p.into_inner());
    *painted = list;
    if !painted.is_empty() {
        unsafe {
            *bytes = painted.as_ptr();
            *len = painted.len();
        }
    }
    OK
}

fn api() -> Option<&'static HostApi> {
    // The host table has process lifetime once attached.
    unsafe { API.load(Ordering::Acquire).as_ref() }
}

/// True when the runtime attached this library natively.
pub fn attached() -> bool {
    api().is_some()
}

/// Adds an input consumer, called in registration order until one handles the event.
pub fn add_consumer(consumer: Consumer) {
    let mut list = CONSUMERS.lock().unwrap_or_else(|p| p.into_inner());
    if !list.iter().any(|c| std::ptr::fn_addr_eq(*c, consumer)) {
        list.push(consumer);
    }
}

unsafe extern "C" fn route_input(_: usize, event: InputEvent) -> u32 {
    // Never unwind into the host.
    std::panic::catch_unwind(|| {
        let consumers = CONSUMERS.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if consumers.iter().any(|consumer| consumer(&event)) {
            HANDLED
        } else {
            PASS
        }
    })
    .unwrap_or(PASS)
}

/// Pointer capture for the registered receiver (drags that leave the region).
pub fn capture() -> i32 {
    let (Some(api), Some(h)) = (api(), *RECEIVER.lock().unwrap_or_else(|p| p.into_inner())) else {
        return DETACHED;
    };
    api.input_capture.map_or(DETACHED, |f| unsafe { f(h) })
}

pub fn release() -> i32 {
    let (Some(api), Some(h)) = (api(), *RECEIVER.lock().unwrap_or_else(|p| p.into_inner())) else {
        return DETACHED;
    };
    api.input_release.map_or(DETACHED, |f| unsafe { f(h) })
}

/// Writes UTF-8 text to the host clipboard (`CLIPBOARD_SYSTEM` or `CLIPBOARD_PRIMARY`).
pub fn clipboard_set(selection: u32, text: &str) -> Result<(), i32> {
    let set = api().and_then(|a| a.clipboard_set).ok_or(DETACHED)?;
    let len = u32::try_from(text.len()).map_err(|_| CAPACITY)?;
    if len > CLIPBOARD_LIMIT {
        return Err(CAPACITY);
    }
    match unsafe { set(selection, text.as_ptr(), len) } {
        OK => Ok(()),
        status => Err(status),
    }
}

/// Reads UTF-8 text from the host clipboard; empty when it holds no text.
pub fn clipboard_get(selection: u32) -> Result<String, i32> {
    let get = api().and_then(|a| a.clipboard_get).ok_or(DETACHED)?;
    let mut buffer = vec![0u8; 256];
    // The clipboard may grow between calls; retry a bounded number of times.
    for _ in 0..4 {
        let mut length = 0u32;
        let status = unsafe {
            get(
                selection,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                &mut length,
            )
        };
        match status {
            OK => {
                buffer.truncate(length as usize);
                return String::from_utf8(buffer).map_err(|_| MALFORMED);
            }
            CAPACITY if length != 0 && length <= CLIPBOARD_LIMIT => {
                buffer.resize(length as usize, 0);
            }
            status => return Err(status),
        }
    }
    Err(CAPACITY)
}

/// Schedules a repeating main-thread timer; the callback returns `TIMER_STOP` to end it.
pub fn timer_schedule(
    interval_ms: u32,
    callback: TimerCallback,
    userdata: usize,
) -> Result<Handle, i32> {
    let schedule = api().and_then(|a| a.timer_schedule).ok_or(DETACHED)?;
    let mut handle = Handle::default();
    match unsafe { schedule(interval_ms, callback, userdata, &mut handle) } {
        OK => Ok(handle),
        status => Err(status),
    }
}

/// Repaints the attached window on the next main-loop pass.
pub fn redraw_request() -> i32 {
    api()
        .and_then(|a| a.redraw_request)
        .map_or(DETACHED, |f| unsafe { f() })
}

pub fn timer_cancel(timer: Handle) -> i32 {
    api()
        .and_then(|a| a.timer_cancel)
        .map_or(DETACHED, |f| unsafe { f(timer) })
}

/// Called by the runtime once, on the main thread, before any event reaches Rust.
///
/// # Safety
/// `api` must be null or point to a host table that lives for the rest of the process.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_core_host_attach(api: *const HostApi) -> i32 {
    let Some(table) = (unsafe { api.as_ref() }) else {
        return MALFORMED;
    };
    if table.version != HOST_API_VERSION {
        return VERSION_MISMATCH;
    }
    if table.size as usize != std::mem::size_of::<HostApi>()
        || table.input_register.is_none()
        || table.clipboard_get.is_none()
        || table.clipboard_set.is_none()
        || table.timer_schedule.is_none()
        || table.timer_cancel.is_none()
    {
        return MALFORMED;
    }
    if API
        .compare_exchange(
            std::ptr::null_mut(),
            api as *mut HostApi,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return CLOSED; // Attached once per process.
    }
    let mut handle = Handle::default();
    let register = table.input_register.unwrap();
    let status = unsafe { register(route_input, 0, &mut handle) };
    if status == OK {
        *RECEIVER.lock().unwrap_or_else(|p| p.into_inner()) = Some(handle);
    }
    if status == OK {
        if let Some(set) = table.region_painter_set {
            unsafe { set(Some(route_paint), 0) };
        }
        set_region_painter(AREA_INFO, REGION_MAIN, crate::cmdbar_paint::region_painter);
    }
    if probe::enabled() {
        probe::start(status);
    }
    status
}

/// 1 when the runtime attached this library natively (callers may then leave input,
/// clipboard and timers to Rust), else 0.
#[no_mangle]
pub extern "C" fn narwhal_ui_core_host_attached() -> u32 {
    u32::from(attached())
}

/// Actual-runtime qualification probe (`NARWHAL_UI_CORE_HOOKS_PROBE=1`): reports what
/// reaches Rust and exercises clipboard and timers through the host table only.
/// F20 writes then reads the clipboard; F19 reads it; buttons and those keys are logged.
mod probe {
    use super::*;
    pub(super) const TEXT: &str = "narwhal hooks \u{20ac} probe";
    pub(super) fn enabled() -> bool {
        std::env::var("NARWHAL_UI_CORE_HOOKS_PROBE").as_deref() == Ok("1")
    }
    fn emit(value: serde_json::Value) {
        eprintln!("NARWHAL_UI_HOOKS {value}");
    }
    unsafe extern "C" fn tick(_: usize, _: Handle, fired: u64) -> u32 {
        emit(serde_json::json!({"event": "timer", "fired": fired}));
        if fired >= 5 {
            TIMER_STOP
        } else {
            TIMER_CONTINUE
        }
    }
    fn consume(e: &InputEvent) -> bool {
        let key = e.kind == KIND_KEY && (e.code == KEY_F1 + 18 || e.code == KEY_F1 + 19);
        if e.kind != KIND_BUTTON && !key {
            return false;
        }
        emit(serde_json::json!({
            "event": "input", "kind": e.kind, "value": e.value, "code": e.code,
            "x": e.x, "y": e.y, "area": e.area, "area_index": e.area_index,
            "region": e.region, "rx": e.region_x, "ry": e.region_y,
            "rw": e.region_width, "rh": e.region_height,
        }));
        if !key || e.value != VALUE_PRESS {
            return false;
        }
        if e.code == KEY_F1 + 19 {
            let set = clipboard_set(CLIPBOARD_SYSTEM, TEXT).err().unwrap_or(OK);
            let got = clipboard_get(CLIPBOARD_SYSTEM);
            emit(serde_json::json!({
                "event": "clipboard_write", "set": set,
                "get": got.as_ref().err().copied().unwrap_or(OK),
                "text": got.unwrap_or_default(),
            }));
        } else {
            let got = clipboard_get(CLIPBOARD_SYSTEM);
            emit(serde_json::json!({
                "event": "clipboard_read",
                "get": got.as_ref().err().copied().unwrap_or(OK),
                "text": got.unwrap_or_default(),
            }));
        }
        true
    }
    /// A solid magenta 24 px square at region-local (10, 10) of every 3D view, built at
    /// paint time: the actual-runtime test reads it back from the screen.
    fn paint(request: &RegionPaintRequest) -> Option<Vec<u8>> {
        let mut list = crate::draw_list::DrawList::new(request.width, request.height, 0).ok()?;
        list.rect([10.0, 10.0, 34.0, 34.0], [1.0, 0.0, 1.0, 1.0])
            .ok()?;
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            emit(serde_json::json!({"event": "paint", "area": request.area,
                "region": request.region, "w": request.width, "h": request.height}))
        });
        list.finish().ok()
    }
    pub(super) fn start(status: i32) {
        add_consumer(consume);
        if std::env::var("NARWHAL_UI_CORE_HOOKS_PROBE_PAINT").as_deref() != Ok("0") {
            set_region_painter(AREA_VIEW3D, REGION_MAIN, paint);
        }
        let timer = timer_schedule(25, tick, 0).err().unwrap_or(OK);
        emit(serde_json::json!({"event": "attach", "status": status, "timer": timer}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    #[test]
    fn layout_matches_host_header() {
        assert_eq!(std::mem::size_of::<InputEvent>(), 92);
        assert_eq!(std::mem::offset_of!(InputEvent, area), 60);
        assert_eq!(std::mem::offset_of!(InputEvent, region_x), 72);
        assert_eq!(std::mem::offset_of!(InputEvent, reserved), 88);
        assert_eq!(
            std::mem::size_of::<HostApi>(),
            8 + 10 * std::mem::size_of::<usize>()
        );
        assert_eq!(std::mem::offset_of!(HostApi, input_register), 8);
        assert_eq!(std::mem::size_of::<Handle>(), 8);
        assert_eq!(std::mem::size_of::<RegionPaintRequest>(), 32);
        assert_eq!(std::mem::offset_of!(RegionPaintRequest, area), 8);
        assert_eq!(std::mem::offset_of!(RegionPaintRequest, height), 24);
    }

    static CLIP: StdMutex<Vec<u8>> = StdMutex::new(Vec::new());
    static TIMERS: StdMutex<Vec<u32>> = StdMutex::new(Vec::new());
    static REGISTERED: StdMutex<Option<(InputCallback, usize)>> = StdMutex::new(None);
    unsafe extern "C" fn reg(cb: InputCallback, data: usize, out: *mut Handle) -> i32 {
        *REGISTERED.lock().unwrap() = Some((cb, data));
        unsafe {
            *out = Handle {
                slot: 1,
                generation: 9,
            }
        };
        OK
    }
    unsafe extern "C" fn one(_: Handle) -> i32 {
        OK
    }
    unsafe extern "C" fn get(_: u32, buf: *mut u8, cap: u32, len: *mut u32) -> i32 {
        let clip = CLIP.lock().unwrap();
        unsafe { *len = clip.len() as u32 };
        if clip.len() > cap as usize {
            return CAPACITY;
        }
        unsafe { std::ptr::copy_nonoverlapping(clip.as_ptr(), buf, clip.len()) };
        OK
    }
    unsafe extern "C" fn set(_: u32, text: *const u8, len: u32) -> i32 {
        *CLIP.lock().unwrap() = unsafe { std::slice::from_raw_parts(text, len as usize) }.to_vec();
        OK
    }
    unsafe extern "C" fn sched(ms: u32, _: TimerCallback, _: usize, out: *mut Handle) -> i32 {
        TIMERS.lock().unwrap().push(ms);
        unsafe {
            *out = Handle {
                slot: 2,
                generation: 3,
            }
        };
        OK
    }
    static FAKE: HostApi = HostApi {
        version: HOST_API_VERSION,
        size: std::mem::size_of::<HostApi>() as u32,
        input_register: Some(reg),
        input_unregister: Some(one),
        input_capture: Some(one),
        input_release: Some(one),
        clipboard_get: Some(get),
        clipboard_set: Some(set),
        timer_schedule: Some(sched),
        timer_cancel: Some(one),
        redraw_request: Some(redraw),
        region_painter_set: Some(painter_set),
    };
    static SOURCE: StdMutex<Option<RegionPaintCallback>> = StdMutex::new(None);
    unsafe extern "C" fn painter_set(cb: Option<RegionPaintCallback>, _: usize) -> i32 {
        *SOURCE.lock().unwrap() = cb;
        OK
    }
    fn info_painter(r: &RegionPaintRequest) -> Option<Vec<u8>> {
        let mut list = crate::draw_list::DrawList::new(r.width, r.height, 0).ok()?;
        list.rect([0.0, 0.0, 4.0, 4.0], [1.0, 1.0, 1.0, 1.0]).ok()?;
        list.finish().ok()
    }
    fn panicking_painter(_: &RegionPaintRequest) -> Option<Vec<u8>> {
        panic!("painter bug")
    }
    unsafe extern "C" fn redraw() -> i32 {
        OK
    }
    static SEEN: StdMutex<Vec<(i32, i32)>> = StdMutex::new(Vec::new());
    fn consumer(e: &InputEvent) -> bool {
        SEEN.lock().unwrap().push((e.region_x, e.region_y));
        e.code == 7
    }

    #[test]
    fn attach_validates_registers_and_routes() {
        let bad = HostApi { version: 1, ..FAKE };
        assert_eq!(
            unsafe { narwhal_ui_core_host_attach(&bad) },
            VERSION_MISMATCH
        );
        let short = HostApi { size: 8, ..FAKE };
        assert_eq!(unsafe { narwhal_ui_core_host_attach(&short) }, MALFORMED);
        assert_eq!(
            unsafe { narwhal_ui_core_host_attach(std::ptr::null()) },
            MALFORMED
        );
        assert_eq!(narwhal_ui_core_host_attached(), 0);
        assert_eq!(clipboard_get(CLIPBOARD_SYSTEM), Err(DETACHED));
        assert_eq!(unsafe { narwhal_ui_core_host_attach(&FAKE) }, OK);
        assert_eq!(narwhal_ui_core_host_attached(), 1);
        assert_eq!(unsafe { narwhal_ui_core_host_attach(&FAKE) }, CLOSED);
        // Clipboard: round trip, including text longer than the first buffer.
        let long = "x\u{e9}".repeat(400);
        clipboard_set(CLIPBOARD_SYSTEM, &long).unwrap();
        assert_eq!(clipboard_get(CLIPBOARD_SYSTEM).unwrap(), long);
        clipboard_set(CLIPBOARD_SYSTEM, "").unwrap();
        assert_eq!(clipboard_get(CLIPBOARD_SYSTEM).unwrap(), "");
        // Timers reach the host table.
        assert_eq!(
            timer_schedule(40, dummy_timer, 0),
            Ok(Handle {
                slot: 2,
                generation: 3
            })
        );
        assert!(TIMERS.lock().unwrap().contains(&40));
        assert_eq!(capture(), OK);
        // Input: the registered receiver routes to consumers in order.
        add_consumer(consumer);
        let (cb, data) = REGISTERED.lock().unwrap().expect("registered at attach");
        let mut e = InputEvent {
            region_x: 5,
            region_y: 6,
            ..InputEvent::default()
        };
        assert_eq!(unsafe { cb(data, e) }, PASS);
        e.code = 7;
        assert_eq!(unsafe { cb(data, e) }, HANDLED);
        assert_eq!(SEEN.lock().unwrap().as_slice(), &[(5, 6), (5, 6)]);
        // R4: attach installed the paint-time source; it builds a valid list for a
        // registered (area, region) and paints nothing for any other or on a panic.
        let source = SOURCE.lock().unwrap().expect("source installed at attach");
        set_region_painter(AREA_INFO, REGION_MAIN, info_painter);
        let mut req = RegionPaintRequest {
            version: HOST_API_VERSION,
            size: std::mem::size_of::<RegionPaintRequest>() as u32,
            area: AREA_INFO,
            area_index: 3,
            region: REGION_MAIN,
            width: 640,
            height: 90,
            reserved: 0,
        };
        let (mut bytes, mut len) = (std::ptr::null(), 0usize);
        assert_eq!(unsafe { source(0, &req, &mut bytes, &mut len) }, OK);
        let list = unsafe { std::slice::from_raw_parts(bytes, len) };
        let summary = crate::draw_list::validate(list).expect("valid list");
        assert_eq!((summary.width, summary.height), (640, 90));
        req.region = REGION_NONE;
        assert_eq!(unsafe { source(0, &req, &mut bytes, &mut len) }, OK);
        assert_eq!((bytes, len), (std::ptr::null(), 0));
        req.region = REGION_MAIN;
        set_region_painter(AREA_INFO, REGION_MAIN, panicking_painter);
        assert_eq!(unsafe { source(0, &req, &mut bytes, &mut len) }, OK);
        assert_eq!(len, 0);
        req.size = 8;
        assert_eq!(unsafe { source(0, &req, &mut bytes, &mut len) }, MALFORMED);
    }
    unsafe extern "C" fn dummy_timer(_: usize, _: Handle, _: u64) -> u32 {
        TIMER_STOP
    }
}
