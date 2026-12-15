use narwhal_host_core::{scheduler::*, *};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

static SERIAL: Mutex<()> = Mutex::new(());
static EVENTS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static ENTERED: AtomicBool = AtomicBool::new(false);
static RELEASE: AtomicBool = AtomicBool::new(false);
unsafe extern "C" fn receive(_: usize, event: Event) {
    EVENTS.lock().unwrap().push(event.payload);
}
struct Reentry {
    session: SessionHandle,
    task: TaskHandle,
    object: ObjectHandle,
}
unsafe extern "C" fn reentrant(data: usize, event: Event) {
    let data = unsafe { &*(data as *const Reentry) };
    assert_eq!(nh_task_poll(data.session, data.task).state, RUNNING);
    assert_eq!(nh_task_cancel(data.session, data.task), BUSY);
    assert_eq!(nh_task_release(data.session, data.task), BUSY);
    assert_eq!(nh_tasks_close(data.session), BUSY);
    assert_eq!(nh_session_destroy(data.session), BUSY);
    assert_eq!(nh_object_invalidate(data.session, data.object), BUSY);
    assert_eq!(nh_tasks_pump(data.session, 1).status, BUSY);
    if event.payload == 700 {
        assert_eq!(
            nh_task_submit(data.session, make_event(data.object, 701)).status,
            OK
        );
    }
}
unsafe extern "C" fn blocking(_: usize, _: Event) {
    ENTERED.store(true, Ordering::SeqCst);
    while !RELEASE.load(Ordering::SeqCst) {
        std::thread::yield_now();
    }
}
fn make_event(object: ObjectHandle, payload: u64) -> Event {
    Event {
        version: VERSION,
        size: std::mem::size_of::<Event>() as u32,
        object,
        kind: 2,
        reserved: 0,
        payload,
    }
}
fn session() -> SessionHandle {
    let result = nh_session_create(Config {
        version: VERSION,
        size: std::mem::size_of::<Config>() as u32,
        reserved: 0,
    });
    assert_eq!(result.status, OK);
    result.handle
}
#[test]
fn queue_lifetime_budget_reentry_and_concurrency_contract() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let h = session();
    let other = session();
    let object = nh_object_create(h).handle;
    let event = make_event(object, 1);
    let mut malformed = event;
    malformed.version += 1;
    assert_eq!(nh_task_submit(h, malformed).status, VERSION_MISMATCH);
    malformed = event;
    malformed.reserved = 1;
    assert_eq!(nh_task_submit(h, malformed).status, MALFORMED);
    malformed = event;
    malformed.kind = 0;
    assert_eq!(nh_task_submit(h, malformed).status, MALFORMED);
    malformed = event;
    malformed.size = 0;
    assert_eq!(nh_task_submit(h, malformed).status, MALFORMED);
    assert_eq!(nh_task_submit(other, event).status, STALE);
    let cb = unsafe { nh_callback_register(h, Some(receive), 0) };
    assert_eq!(cb.status, OK);
    let tasks: Vec<_> = (0..TASK_LIMIT)
        .map(|i| {
            let t = nh_task_submit(h, make_event(object, i as u64));
            assert_eq!(t.status, OK);
            t.handle
        })
        .collect();
    assert_eq!(nh_task_submit(h, event).status, CAPACITY);
    assert_eq!(nh_task_poll(other, tasks[0]).status, STALE);
    assert_eq!(nh_task_release(h, tasks[0]), BUSY);
    assert_eq!(nh_tasks_pump(h, 0).status, MALFORMED);
    assert_eq!(nh_tasks_pump(h, 65).status, MALFORMED);
    assert_eq!(nh_task_cancel(h, tasks[1]), OK);
    assert_eq!(nh_task_cancel(h, tasks[1]), OK);
    assert_eq!(nh_task_poll(h, tasks[1]).state, CANCELLED);
    let first = nh_tasks_pump(h, 2);
    assert_eq!((first.status, first.completed), (OK, 2));
    assert_eq!(*EVENTS.lock().unwrap(), vec![0, 2]);
    assert_eq!(nh_task_poll(h, tasks[0]).state, COMPLETED);
    assert_eq!(nh_task_cancel(h, tasks[0]), CLOSED);
    assert_eq!(nh_task_submit(h, event).status, CAPACITY); // receipts count
    assert_eq!(nh_task_release(h, tasks[0]), OK);
    assert_eq!(nh_task_poll(h, tasks[0]).status, STALE);
    let reuse = nh_task_submit(h, make_event(object, 99));
    assert_eq!(reuse.status, OK);
    assert_eq!(reuse.handle.slot, tasks[0].slot);
    assert_ne!(reuse.handle.generation, tasks[0].generation);
    assert_eq!(nh_task_cancel(h, tasks[0]), STALE);
    assert_eq!(nh_tasks_pump(h, 64).completed, 62);
    let values = EVENTS.lock().unwrap().clone();
    let expected: Vec<u64> = (0..64).filter(|v| *v != 1).chain([99]).collect();
    assert_eq!(values, expected); // slot reuse must not jump FIFO
    for task in tasks.iter().skip(1).copied().chain([reuse.handle]) {
        assert_eq!(nh_task_release(h, task), OK);
    }
    assert_eq!(nh_callback_unregister(h, cb.handle), OK);

    let pending = nh_task_submit(h, event).handle;
    assert_eq!(nh_object_invalidate(h, object), OK);
    assert_eq!(nh_task_poll(h, pending).state, CANCELLED);
    assert_eq!(nh_tasks_pump(h, 64).completed, 0);
    assert_eq!(nh_task_submit(h, event).status, STALE);
    let fresh = nh_object_create(h).handle;
    assert_eq!(fresh.slot, object.slot);
    assert_ne!(fresh.generation, object.generation);
    assert_eq!(nh_task_poll(h, pending).state, CANCELLED);
    assert_eq!(nh_task_release(h, pending), OK);

    let task = nh_task_submit(h, make_event(fresh, 700)).handle;
    let reentry = Reentry {
        session: h,
        task,
        object: fresh,
    };
    let cb = unsafe { nh_callback_register(h, Some(reentrant), &reentry as *const _ as usize) };
    assert_eq!(cb.status, OK);
    assert_eq!(nh_tasks_pump(h, 64).completed, 1); // callback submission waits next pump
    assert_eq!(nh_task_poll(h, task).state, COMPLETED);
    assert_eq!(nh_callback_unregister(h, cb.handle), OK);
    assert_eq!(nh_task_release(h, task), OK);
    assert_eq!(nh_tasks_pump(h, 1).completed, 1);

    let cb = unsafe { nh_callback_register(h, Some(blocking), 0) };
    assert_eq!(cb.status, OK);
    let task = nh_task_submit(h, make_event(fresh, 800)).handle;
    let worker = std::thread::spawn(move || nh_tasks_pump(h, 1));
    while !ENTERED.load(Ordering::SeqCst) {
        std::thread::yield_now();
    }
    let cancel = nh_task_cancel(h, task);
    let destroy = nh_session_destroy(h);
    let close = nh_tasks_close(h);
    let unregister = nh_callback_unregister(h, cb.handle);
    let invalidate = nh_object_invalidate(h, fresh);
    let poll = nh_task_poll(h, task);
    let unrelated = nh_object_create(other);
    RELEASE.store(true, Ordering::SeqCst);
    assert_eq!(worker.join().unwrap().completed, 1);
    assert_eq!(
        (cancel, destroy, close, unregister, invalidate),
        (BUSY, BUSY, BUSY, BUSY, BUSY)
    );
    assert_eq!((poll.status, poll.state), (OK, RUNNING));
    assert_eq!(unrelated.status, OK);
    assert_eq!(nh_callback_unregister(h, cb.handle), OK);
    let pending = nh_task_submit(h, make_event(fresh, 900)).handle;
    assert_eq!(nh_tasks_close(h), OK);
    assert_eq!(nh_tasks_close(h), OK);
    assert_eq!(nh_task_poll(h, pending).state, CANCELLED);
    assert_eq!(nh_task_submit(h, make_event(fresh, 901)).status, CLOSED);
    assert_eq!(nh_tasks_pump(h, 64).completed, 0);
    assert_eq!(nh_session_destroy(h), OK);
    assert_eq!(nh_task_poll(h, pending).status, STALE);
    assert_eq!(nh_tasks_pump(h, 1).status, STALE);
    assert_eq!(nh_session_destroy(other), OK);
}

#[test]
fn primary_window_close_and_post_teardown_isolation() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    use std::sync::atomic::AtomicUsize;
    static POST_CLOSE_CALLS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn count_cb(_: usize, _: Event) {
        POST_CLOSE_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    let h = session();
    let obj = nh_object_create(h);
    assert_eq!(obj.status, OK);
    let cb = unsafe { nh_callback_register(h, Some(count_cb), 0) };
    assert_eq!(cb.status, OK);
    let t1 = nh_task_submit(h, make_event(obj.handle, 10));
    let t2 = nh_task_submit(h, make_event(obj.handle, 20));
    assert_eq!((t1.status, t2.status), (OK, OK));

    // Invalidate object inside primary-window close: both queued tasks cancel immediately.
    assert_eq!(nh_object_invalidate(h, obj.handle), OK);
    assert_eq!(nh_task_poll(h, t1.handle).state, CANCELLED);
    assert_eq!(nh_task_poll(h, t2.handle).state, CANCELLED);
    assert_eq!(nh_tasks_pump(h, 4).completed, 0);
    assert_eq!(POST_CLOSE_CALLS.load(Ordering::SeqCst), 0);

    // Close is idempotent and permanently blocks new submissions.
    assert_eq!(nh_tasks_close(h), OK);
    assert_eq!(nh_tasks_close(h), OK);
    let obj2 = nh_object_create(h);
    assert_eq!(obj2.status, OK);
    assert_eq!(
        nh_task_submit(h, make_event(obj2.handle, 30)).status,
        CLOSED
    );

    // Destroy tears down the session; all subsequent scheduler calls report STALE.
    assert_eq!(nh_session_destroy(h), OK);
    assert_eq!(nh_task_poll(h, t1.handle).status, STALE);
    assert_eq!(nh_task_cancel(h, t1.handle), STALE);
    assert_eq!(nh_task_release(h, t1.handle), STALE);
    assert_eq!(nh_tasks_close(h), STALE);
    assert_eq!(nh_tasks_pump(h, 1).status, STALE);
    assert_eq!(nh_task_submit(h, make_event(obj2.handle, 40)).status, STALE);
    assert_eq!(POST_CLOSE_CALLS.load(Ordering::SeqCst), 0);
}
