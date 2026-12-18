//! Repeating main-thread timers on the host pump (H4). The host supplies a monotonic
//! millisecond clock to `nh_timers_pump`; this module owns due times, repetition,
//! cancellation and the in-flight fence. No host pointer, clock or closure is stored.
use super::*;
use scheduler::{PumpResult, CLOSED};

/// Concurrent timers per session.
pub const TIMER_LIMIT: usize = 32;
/// Longest accepted interval (one hour). Zero is refused: a timer is never a busy loop.
pub const TIMER_MAX_INTERVAL_MS: u32 = 3_600_000;
/// Callback return values.
pub const TIMER_CONTINUE: u32 = 0;
pub const TIMER_STOP: u32 = 1;
handle!(TimerHandle);
result!(TimerResult, TimerHandle);

/// `fired` counts this timer's calls, starting at 1. Must not unwind or block on the
/// registry; it may schedule or cancel timers (including itself) reentrantly.
pub type TimerCallback = unsafe extern "C" fn(usize, TimerHandle, u64) -> u32;

pub(super) struct Timer {
    callback: TimerCallback,
    userdata: usize,
    interval: u64,
    due: u64,
    fired: u64,
    running: bool,
    cancelled: bool,
}

/// Schedules `callback` every `interval_ms`, first at `now_ms + interval_ms`.
#[no_mangle]
pub extern "C" fn nh_timer_schedule(
    h: SessionHandle,
    interval_ms: u32,
    callback: Option<TimerCallback>,
    userdata: usize,
    now_ms: u64,
) -> TimerResult {
    let mut handle = TimerHandle::default();
    let status = locked(|r| {
        let Some(callback) = callback else {
            return MALFORMED;
        };
        if interval_ms == 0 || interval_ms > TIMER_MAX_INTERVAL_MS {
            return MALFORMED;
        }
        // Like task submission, scheduling is allowed from inside a running callback.
        let Some(s) = r.session(h) else { return STALE };
        if !s.accepting_tasks {
            return CLOSED;
        }
        if s.timers.len() == TIMER_LIMIT && s.timers.iter().all(Option::is_some) {
            return CAPACITY;
        }
        let Some(generation) = r.generation() else {
            return CAPACITY;
        };
        let Some(s) = r.session(h) else { return STALE };
        let interval = u64::from(interval_ms);
        let timer = Timer {
            callback,
            userdata,
            interval,
            due: now_ms.saturating_add(interval),
            fired: 0,
            running: false,
            cancelled: false,
        };
        let Some(slot) = insert(&mut s.timers, TIMER_LIMIT, generation, timer) else {
            return CAPACITY;
        };
        handle = TimerHandle { slot, generation };
        OK
    });
    TimerResult { status, handle }
}

/// Cancels a timer. A running timer finishes its current call and is then removed.
#[no_mangle]
pub extern "C" fn nh_timer_cancel(h: SessionHandle, timer: TimerHandle) -> i32 {
    locked(|r| {
        let Some(s) = r.session(h) else { return STALE };
        let Some(t) = get(&mut s.timers, timer.slot, timer.generation) else {
            return STALE;
        };
        if t.cancelled {
            return STALE;
        }
        if t.running {
            t.cancelled = true;
            return OK;
        }
        s.timers[timer.slot as usize - 1] = None;
        OK
    })
}

/// Number of live (not cancelled) timers; diagnostic.
#[no_mangle]
pub extern "C" fn nh_timers_live(h: SessionHandle) -> u32 {
    let mut live = 0;
    locked(|r| {
        let Some(s) = r.session(h) else { return STALE };
        live = s
            .timers
            .iter()
            .flatten()
            .filter(|e| !e.value.cancelled)
            .count() as u32;
        OK
    });
    live
}

/// `(slot, generation, callback, userdata, fired)` of a timer picked by one pump.
type Due = (u32, u32, TimerCallback, usize, u64);

/// Runs every timer due at `now_ms` once, earliest due first. A late timer fires once
/// (missed periods are skipped, never replayed in a burst). Timers scheduled by a
/// callback during this pump are not run until a later pump.
#[no_mangle]
pub extern "C" fn nh_timers_pump(h: SessionHandle, now_ms: u64) -> PumpResult {
    let mut due: [Option<Due>; TIMER_LIMIT] = [None; TIMER_LIMIT];
    let status = locked(|r| {
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let mut picked: Vec<(u64, u32, u32)> = s
            .timers
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let e = e.as_ref()?;
                (!e.value.cancelled && e.value.due <= now_ms).then_some((
                    e.value.due,
                    i as u32 + 1,
                    e.generation,
                ))
            })
            .collect();
        picked.sort_unstable();
        for (dest, (_, slot, generation)) in due.iter_mut().zip(picked) {
            let Some(t) = get(&mut s.timers, slot, generation) else {
                return FAILED;
            };
            t.running = true;
            t.fired += 1;
            *dest = Some((slot, generation, t.callback, t.userdata, t.fired));
        }
        if due[0].is_some() {
            s.in_flight = true;
        }
        OK
    });
    if status != OK {
        return PumpResult {
            status,
            completed: 0,
        };
    }
    if due[0].is_none() {
        return PumpResult {
            status: OK,
            completed: 0,
        };
    }
    let mut results = [TIMER_CONTINUE; TIMER_LIMIT];
    let mut completed = 0;
    for (i, entry) in due.iter().enumerate() {
        let Some((slot, generation, callback, userdata, fired)) = *entry else {
            break;
        };
        // No host code under the registry lock; the session fence is held instead.
        results[i] = unsafe { callback(userdata, TimerHandle { slot, generation }, fired) };
        completed += 1;
    }
    let status = match REGISTRY.lock() {
        Ok(mut r) => match r.session(h) {
            Some(s) => {
                s.in_flight = false;
                for (i, entry) in due.iter().enumerate() {
                    let Some((slot, generation, ..)) = *entry else {
                        break;
                    };
                    let Some(t) = get(&mut s.timers, slot, generation) else {
                        continue;
                    };
                    t.running = false;
                    if t.cancelled || results[i] == TIMER_STOP {
                        s.timers[slot as usize - 1] = None;
                        continue;
                    }
                    t.due = t.due.saturating_add(t.interval);
                    if t.due <= now_ms {
                        t.due = now_ms.saturating_add(t.interval);
                    }
                }
                OK
            }
            None => STALE,
        },
        Err(_) => FAILED,
    };
    PumpResult { status, completed }
}
