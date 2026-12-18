//! Normalized native input events: validation, focus, capture and handler-chain routing.
//! The host normalizes its own events (C++ owns host enums/pointers); this module owns
//! the contract and the routing policy. No host addresses or host enum values enter here
//! except `host_code`, an opaque diagnostic integer that is never interpreted.
use super::*;
use scheduler::CLOSED;
use services::WindowHandle;

pub const KIND_KEY: u32 = 1;
pub const KIND_BUTTON: u32 = 2;
pub const KIND_MOTION: u32 = 3;
pub const KIND_WHEEL: u32 = 4;
pub const KIND_FOCUS: u32 = 5;
pub const VALUE_NONE: u32 = 0;
pub const VALUE_PRESS: u32 = 1;
pub const VALUE_RELEASE: u32 = 2;
pub const VALUE_REPEAT: u32 = 3;
pub const VALUE_DOUBLE: u32 = 4;
/// Same bit assignment as `host_sdk::input` (SHIFT/CTRL/ALT/META), plus HYPER.
pub const MOD_SHIFT: u32 = 1;
pub const MOD_CTRL: u32 = 2;
pub const MOD_ALT: u32 = 4;
pub const MOD_META: u32 = 8;
pub const MOD_HYPER: u32 = 16;
const MOD_ALL: u32 = MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_META | MOD_HYPER;
/// Output-only delivery flags; producers must send zero.
pub const FLAG_FOCUSED: u32 = 1;
pub const FLAG_CAPTURED: u32 = 2;
/// Area kinds (OURS: normalized from the host's space types by the shim).
pub const AREA_NONE: u32 = 0;
pub const AREA_VIEW3D: u32 = 1;
pub const AREA_INFO: u32 = 2;
pub const AREA_STATUSBAR: u32 = 3;
pub const AREA_TOPBAR: u32 = 4;
pub const AREA_OTHER: u32 = 15;
/// Region kinds (OURS: normalized from the host's region types by the shim).
pub const REGION_NONE: u32 = 0;
pub const REGION_MAIN: u32 = 1;
pub const REGION_HEADER: u32 = 2;
pub const REGION_FOOTER: u32 = 3;
pub const REGION_TOOLS: u32 = 4;
pub const REGION_SIDEBAR: u32 = 5;
pub const REGION_TOOL_HEADER: u32 = 6;
pub const REGION_OTHER: u32 = 15;
pub const PASS: u32 = 0;
pub const HANDLED: u32 = 1;
/// OURS: normalized key codes. Zero means "no normalized code" (still delivered).
pub const KEY_UNMAPPED: u32 = 0;
pub const KEY_ESCAPE: u32 = 0x100;
pub const KEY_ENTER: u32 = 0x101;
pub const KEY_TAB: u32 = 0x102;
pub const KEY_BACKSPACE: u32 = 0x103;
pub const KEY_DELETE: u32 = 0x104;
pub const KEY_INSERT: u32 = 0x105;
pub const KEY_HOME: u32 = 0x106;
pub const KEY_END: u32 = 0x107;
pub const KEY_PAGE_UP: u32 = 0x108;
pub const KEY_PAGE_DOWN: u32 = 0x109;
pub const KEY_LEFT: u32 = 0x10A;
pub const KEY_RIGHT: u32 = 0x10B;
pub const KEY_UP: u32 = 0x10C;
pub const KEY_DOWN: u32 = 0x10D;
pub const KEY_F1: u32 = 0x110;
pub const KEY_F24: u32 = 0x127;
pub const KEY_MODIFIER_FIRST: u32 = 0x130;
pub const KEY_MODIFIER_LAST: u32 = 0x137;
pub const KEY_PAD_FIRST: u32 = 0x140;
pub const KEY_PAD_LAST: u32 = 0x14F;
pub const BUTTON_LAST: u32 = 7;
pub const WHEEL_LAST: u32 = 4;
pub const TEXT_BYTES: usize = 8;
/// Nested captures per window (the host's modal-handler stack depth for one window).
pub const CAPTURE_DEPTH: usize = 8;
const CHAIN: usize = CAPTURE_DEPTH + CALLBACKS;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputEvent {
    pub version: u32,
    pub size: u32,
    pub window: WindowHandle,
    pub kind: u32,
    pub value: u32,
    pub code: u32,
    pub host_code: u32,
    pub modifiers: u32,
    pub flags: u32,
    pub x: i32,
    pub y: i32,
    pub text_len: u32,
    pub text: [u8; TEXT_BYTES],
    /// Host area under the pointer (`AREA_*`), its 1-based position in the window's
    /// area list (an opaque per-layout identity), and the region kind (`REGION_*`).
    pub area: u32,
    pub area_index: u32,
    pub region: u32,
    /// Pointer relative to the region's lower-left corner (same axes as `x`/`y`) and
    /// the region size in pixels. All zero when `region` is `REGION_NONE`.
    pub region_x: i32,
    pub region_y: i32,
    pub region_width: u32,
    pub region_height: u32,
    pub reserved: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputResult {
    pub status: i32,
    pub handled: u32,
    pub delivered: u32,
}
/// Returns PASS or HANDLED. Must not unwind or retain the event's text beyond the call.
pub type InputCallback = unsafe extern "C" fn(usize, InputEvent) -> u32;
pub(super) struct Capture {
    window: WindowHandle,
    stack: Vec<CallbackHandle>,
}

fn key_code(code: u32) -> bool {
    matches!(code,
        KEY_UNMAPPED | 0x20..=0x60 | 0x7B..=0x7E | KEY_ESCAPE..=KEY_DOWN | KEY_F1..=KEY_F24
        | KEY_MODIFIER_FIRST..=KEY_MODIFIER_LAST | KEY_PAD_FIRST..=KEY_PAD_LAST)
}

fn region_valid(e: &InputEvent) -> bool {
    let area_ok = matches!(e.area, AREA_NONE..=AREA_TOPBAR | AREA_OTHER);
    let region_ok = matches!(e.region, REGION_NONE..=REGION_TOOL_HEADER | REGION_OTHER);
    if !area_ok || !region_ok {
        return false;
    }
    if e.area == AREA_NONE && (e.area_index != 0 || e.region != REGION_NONE) {
        return false;
    }
    if e.area != AREA_NONE && e.area_index == 0 {
        return false;
    }
    if e.region == REGION_NONE {
        return e.region_x == 0 && e.region_y == 0 && e.region_width == 0 && e.region_height == 0;
    }
    // The region is the one under the pointer, so the local point lies inside it.
    e.region_x >= 0
        && e.region_y >= 0
        && (e.region_x as u32) < e.region_width
        && (e.region_y as u32) < e.region_height
}

/// Pure contract check of a producer event. Returns OK, VERSION_MISMATCH or MALFORMED.
pub fn validate(e: &InputEvent) -> i32 {
    if e.version != VERSION {
        return VERSION_MISMATCH;
    }
    if e.size != std::mem::size_of::<InputEvent>() as u32
        || e.reserved != 0
        || e.flags != 0
        || e.modifiers & !MOD_ALL != 0
        || e.text_len as usize > TEXT_BYTES
        || !region_valid(e)
    {
        return MALFORMED;
    }
    let len = e.text_len as usize;
    if e.text[len..].iter().any(|&b| b != 0) {
        return MALFORMED;
    }
    if len != 0 {
        let typed = e.kind == KIND_KEY && matches!(e.value, VALUE_PRESS | VALUE_REPEAT);
        // Exactly one Unicode scalar: invalid UTF-8 (including encoded surrogates),
        // control characters and multi-character strings are refused, never truncated.
        let one = std::str::from_utf8(&e.text[..len]).ok().and_then(|s| {
            let mut chars = s.chars();
            let c = chars.next()?;
            (chars.next().is_none() && !c.is_control()).then_some(c)
        });
        if !typed || one.is_none() {
            return MALFORMED;
        }
    }
    let ok = match e.kind {
        KIND_KEY => {
            matches!(e.value, VALUE_PRESS | VALUE_RELEASE | VALUE_REPEAT) && key_code(e.code)
        }
        KIND_BUTTON => {
            matches!(e.value, VALUE_PRESS | VALUE_RELEASE | VALUE_DOUBLE)
                && (1..=BUTTON_LAST).contains(&e.code)
        }
        KIND_MOTION => e.value == VALUE_NONE && e.code == 0,
        KIND_WHEEL => e.value == VALUE_PRESS && (1..=WHEEL_LAST).contains(&e.code),
        KIND_FOCUS => matches!(e.value, VALUE_PRESS | VALUE_RELEASE) && e.code == 0,
        _ => false,
    };
    if ok {
        OK
    } else {
        MALFORMED
    }
}
fn live_window(s: &mut Session, w: WindowHandle) -> bool {
    matches!(
        get(&mut s.objects, w.slot, w.generation),
        Some(HostObject::Window { .. })
    )
}
fn live_callback(s: &mut Session, c: CallbackHandle) -> bool {
    get(&mut s.input_callbacks, c.slot, c.generation).is_some()
}
/// Drop captures whose window or callbacks no longer exist. Generations never revive,
/// so a capture cannot leak onto a window or callback that later reuses the slot.
fn prune(s: &mut Session) {
    let mut captures = std::mem::take(&mut s.captures);
    captures.retain_mut(|c| {
        if !live_window(s, c.window) {
            return false;
        }
        c.stack.retain(|&h| live_callback(s, h));
        !c.stack.is_empty()
    });
    s.captures = captures;
}

/// # Safety
/// Callback code and userdata must remain valid until successful unregister or session
/// destruction. The callback must not unwind across the C ABI.
#[no_mangle]
pub unsafe extern "C" fn nh_input_register(
    h: SessionHandle,
    callback: Option<InputCallback>,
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
            Err(e) => return e,
        };
        let Some(slot) = insert(
            &mut s.input_callbacks,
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
/// Unregistration also ends every capture held by the callback.
#[no_mangle]
pub extern "C" fn nh_input_unregister(h: SessionHandle, callback: CallbackHandle) -> i32 {
    locked(|r| {
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(e) => return e,
        };
        if !live_callback(s, callback) {
            return STALE;
        }
        s.input_callbacks[callback.slot as usize - 1] = None;
        prune(s);
        OK
    })
}
/// Push `callback` on `window`'s capture stack: it is offered events for that window
/// before any uncaptured callback, newest capture first (host modal-handler order).
#[no_mangle]
pub extern "C" fn nh_input_capture(
    h: SessionHandle,
    window: WindowHandle,
    callback: CallbackHandle,
) -> i32 {
    locked(|r| {
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(e) => return e,
        };
        if !s.accepting_tasks {
            return CLOSED;
        }
        if !live_window(s, window) || !live_callback(s, callback) {
            return STALE;
        }
        prune(s);
        let index = match s.captures.iter().position(|c| c.window == window) {
            Some(i) => i,
            None => {
                s.captures.push(Capture {
                    window,
                    stack: Vec::new(),
                });
                s.captures.len() - 1
            }
        };
        let stack = &mut s.captures[index].stack;
        if stack.contains(&callback) {
            return MALFORMED; // Already capturing: release first, never stack twice.
        }
        if stack.len() == CAPTURE_DEPTH {
            return CAPACITY;
        }
        stack.push(callback);
        OK
    })
}
#[no_mangle]
pub extern "C" fn nh_input_release(
    h: SessionHandle,
    window: WindowHandle,
    callback: CallbackHandle,
) -> i32 {
    locked(|r| {
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(e) => return e,
        };
        prune(s);
        let Some(c) = s.captures.iter_mut().find(|c| c.window == window) else {
            return STALE;
        };
        let Some(i) = c.stack.iter().position(|&x| x == callback) else {
            return STALE;
        };
        c.stack.remove(i);
        prune(s);
        OK
    })
}
/// Deliver one normalized event synchronously on the owning thread. Captures for the
/// event's window are offered it first (newest first, flagged CAPTURED), then remaining
/// callbacks in slot order; delivery stops at the first HANDLED. An invalid callback
/// return stops delivery and reports FAILED with `handled == 0`: never consumption.
#[no_mangle]
pub extern "C" fn nh_input_dispatch(h: SessionHandle, event: InputEvent) -> InputResult {
    let mut chain: [Option<(InputCallback, usize, bool)>; CHAIN] = [None; CHAIN];
    let mut delivered_event = event;
    let status = locked(|r| {
        let v = validate(&event);
        if v != OK {
            return v;
        }
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(e) => return e,
        };
        if !s.accepting_tasks {
            return CLOSED;
        }
        if !live_window(s, event.window) {
            return STALE;
        }
        if event.kind == KIND_FOCUS {
            if event.value == VALUE_PRESS {
                s.focus = Some(event.window);
            } else if s.focus == Some(event.window) {
                s.focus = None;
            }
        }
        if s.focus == Some(event.window) {
            delivered_event.flags |= FLAG_FOCUSED;
        }
        prune(s);
        let mut n = 0;
        let mut seen = [CallbackHandle::default(); CAPTURE_DEPTH];
        if let Some(c) = s.captures.iter().find(|c| c.window == event.window) {
            for &cb in c.stack.iter().rev() {
                if let Some(e) = cb
                    .slot
                    .checked_sub(1)
                    .and_then(|idx| s.input_callbacks.get(idx as usize))
                    .and_then(Option::as_ref)
                {
                    seen[n] = cb;
                    chain[n] = Some((e.value.0, e.value.1, true));
                    n += 1;
                }
            }
        }
        for (i, entry) in s.input_callbacks.iter().enumerate() {
            if let Some(e) = entry {
                let handle = CallbackHandle {
                    slot: i as u32 + 1,
                    generation: e.generation,
                };
                if !seen[..n].contains(&handle) {
                    chain[n] = Some((e.value.0, e.value.1, false));
                    n += 1;
                }
            }
        }
        s.in_flight = true;
        OK
    });
    if status != OK {
        return InputResult {
            status,
            handled: 0,
            delivered: 0,
        };
    }
    let (mut handled, mut delivered, mut failed) = (0, 0, false);
    for (callback, userdata, captured) in chain.into_iter().flatten() {
        let mut e = delivered_event;
        if captured {
            e.flags |= FLAG_CAPTURED;
        }
        // The in-flight fence keeps code/userdata registered; no registry lock is held.
        let answer = unsafe { callback(userdata, e) };
        delivered += 1;
        match answer {
            PASS => {}
            HANDLED => {
                handled = 1;
                break;
            }
            _ => {
                failed = true;
                break;
            }
        }
    }
    let status = match REGISTRY.lock() {
        Ok(mut r) => match r.session(h) {
            Some(s) => {
                s.in_flight = false;
                if failed {
                    FAILED
                } else {
                    OK
                }
            }
            None => STALE,
        },
        Err(_) => FAILED,
    };
    InputResult {
        status,
        handled,
        delivered,
    }
}
