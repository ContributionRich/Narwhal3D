use narwhal_host_core::{scheduler::*, timers::*, *};
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());
static CALLS: Mutex<Vec<(usize, u64)>> = Mutex::new(Vec::new());
static REENTRY: Mutex<Vec<i32>> = Mutex::new(Vec::new());
static SELF_CANCEL: Mutex<Option<(SessionHandle, TimerHandle)>> = Mutex::new(None);

fn session() -> SessionHandle {
    let s = nh_session_create(Config {
        version: VERSION,
        size: std::mem::size_of::<Config>() as u32,
        reserved: 0,
    });
    assert_eq!(s.status, OK);
    s.handle
}
unsafe extern "C" fn record(id: usize, _: TimerHandle, fired: u64) -> u32 {
    CALLS.lock().unwrap().push((id, fired));
    // id 9 stops itself after its second call.
    if id == 9 && fired == 2 {
        TIMER_STOP
    } else {
        TIMER_CONTINUE
    }
}
unsafe extern "C" fn reenter(session: usize, me: TimerHandle, fired: u64) -> u32 {
    let s = SessionHandle {
        slot: (session >> 32) as u32,
        generation: session as u32,
    };
    CALLS.lock().unwrap().push((7, fired));
    let mut results = REENTRY.lock().unwrap();
    results.push(nh_timer_schedule(s, 5, Some(record), 1, 0).status);
    results.push(nh_tasks_pump(s, 1).status);
    results.push(nh_timer_cancel(s, me));
    TIMER_CONTINUE
}
unsafe extern "C" fn cancel_other(_: usize, _: TimerHandle, _: u64) -> u32 {
    if let Some((s, other)) = SELF_CANCEL.lock().unwrap().take() {
        REENTRY.lock().unwrap().push(nh_timer_cancel(s, other));
    }
    TIMER_CONTINUE
}
fn calls() -> Vec<(usize, u64)> {
    std::mem::take(&mut *CALLS.lock().unwrap())
}

#[test]
fn layout_matches_c_header() {
    assert_eq!(std::mem::size_of::<TimerHandle>(), 8);
    assert_eq!(std::mem::size_of::<TimerResult>(), 12);
    assert_eq!(std::mem::offset_of!(TimerResult, handle), 4);
}

#[test]
fn repeats_on_interval_skips_missed_periods_and_stops() {
    let _g = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    calls();
    let s = session();
    let a = nh_timer_schedule(s, 100, Some(record), 1, 1_000);
    assert_eq!(a.status, OK);
    let b = nh_timer_schedule(s, 30, Some(record), 9, 1_000);
    assert_eq!(b.status, OK);
    assert_eq!(nh_timers_live(s), 2);
    // Nothing due yet.
    assert_eq!(nh_timers_pump(s, 1_029).completed, 0);
    assert!(calls().is_empty());
    // b due at 1030; a at 1100.
    assert_eq!(nh_timers_pump(s, 1_030).completed, 1);
    assert_eq!(calls(), vec![(9, 1)]);
    // Late pump: both due, earliest due first; b stops itself on its second call.
    let r = nh_timers_pump(s, 1_250);
    assert_eq!((r.status, r.completed), (OK, 2));
    assert_eq!(calls(), vec![(9, 2), (1, 1)]);
    assert_eq!(nh_timers_live(s), 1);
    // a was late (1100 -> 1250): next due is 1350, not a burst at 1200.
    assert_eq!(nh_timers_pump(s, 1_349).completed, 0);
    assert_eq!(nh_timers_pump(s, 1_350).completed, 1);
    assert_eq!(calls(), vec![(1, 2)]);
    // Cancel is immediate and the handle is then stale.
    assert_eq!(nh_timer_cancel(s, a.handle), OK);
    assert_eq!(nh_timer_cancel(s, a.handle), STALE);
    assert_eq!(nh_timers_pump(s, 99_999).completed, 0);
    assert_eq!(nh_timers_live(s), 0);
    assert_eq!(nh_session_destroy(s), OK);
}

#[test]
fn refuses_malformed_capacity_and_closed() {
    let _g = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let s = session();
    assert_eq!(
        nh_timer_schedule(s, 0, Some(record), 1, 0).status,
        MALFORMED
    );
    assert_eq!(
        nh_timer_schedule(s, TIMER_MAX_INTERVAL_MS + 1, Some(record), 1, 0).status,
        MALFORMED
    );
    assert_eq!(nh_timer_schedule(s, 10, None, 1, 0).status, MALFORMED);
    for _ in 0..TIMER_LIMIT {
        assert_eq!(nh_timer_schedule(s, 10, Some(record), 1, 0).status, OK);
    }
    assert_eq!(
        nh_timer_schedule(s, 10, Some(record), 1, 0).status,
        CAPACITY
    );
    let stale = TimerHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(nh_timer_cancel(s, stale), STALE);
    assert_eq!(nh_tasks_close(s), OK);
    assert_eq!(nh_timer_schedule(s, 10, Some(record), 1, 0).status, 7);
    assert_eq!(nh_session_destroy(s), OK);
    assert_eq!(nh_timer_schedule(s, 10, Some(record), 1, 0).status, STALE);
    assert_eq!(nh_timers_pump(s, 0).status, STALE);
    calls();
}

#[test]
fn callbacks_run_fenced_and_may_schedule_or_cancel() {
    let _g = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    calls();
    REENTRY.lock().unwrap().clear();
    let s = session();
    let packed = ((s.slot as usize) << 32) | s.generation as usize;
    let t = nh_timer_schedule(s, 10, Some(reenter), packed, 0);
    assert_eq!(t.status, OK);
    assert_eq!(nh_timers_pump(s, 10).completed, 1);
    // schedule OK while fenced, a nested pump is BUSY, self-cancel is deferred OK.
    assert_eq!(*REENTRY.lock().unwrap(), vec![OK, BUSY, OK]);
    assert_eq!(calls(), vec![(7, 1)]);
    // The cancelled timer is gone; the one scheduled from the callback remains and
    // did not run in the pump that created it.
    assert_eq!(nh_timers_live(s), 1);
    assert_eq!(nh_timers_pump(s, 15).completed, 1);
    assert_eq!(calls(), vec![(1, 1)]);
    // A callback cancelling a timer that is due in the same pump: it still runs once
    // (it was already picked) and is then removed.
    let victim = nh_timer_schedule(s, 10, Some(record), 3, 100);
    let killer = nh_timer_schedule(s, 5, Some(cancel_other), 0, 105);
    assert_eq!((victim.status, killer.status), (OK, OK));
    *SELF_CANCEL.lock().unwrap() = Some((s, victim.handle));
    REENTRY.lock().unwrap().clear();
    nh_timers_pump(s, 110);
    assert_eq!(*REENTRY.lock().unwrap(), vec![OK]);
    assert_eq!(nh_timer_cancel(s, victim.handle), STALE);
    assert_eq!(nh_session_destroy(s), OK);
    calls();
}
