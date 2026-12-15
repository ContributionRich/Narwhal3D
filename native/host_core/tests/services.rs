use narwhal_host_core::{scheduler::*, services::*, *};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Mutex,
};
static SERIAL: Mutex<()> = Mutex::new(());
static CALLS: AtomicUsize = AtomicUsize::new(0);
struct Context {
    session: SessionHandle,
    doc: DocumentHandle,
    window: WindowHandle,
    resubmit: bool,
    fail: bool,
}
unsafe extern "C" fn redraw(data: usize, window: WindowHandle) -> i32 {
    let c = unsafe { &*(data as *const Context) };
    assert_eq!(window, c.window);
    CALLS.fetch_add(1, Ordering::SeqCst);
    assert_eq!(nh_document_invalidate(c.session, c.doc), BUSY);
    assert_eq!(nh_window_invalidate(c.session, window), BUSY);
    assert_eq!(nh_session_destroy(c.session), BUSY);
    assert_eq!(nh_tasks_close(c.session), BUSY);
    assert_eq!(
        unsafe { nh_redraw_dispatch(c.session, window, Some(redraw), data) }.status,
        BUSY
    );
    if c.resubmit {
        let session = c.session;
        assert_eq!(
            std::thread::spawn(move || nh_redraw_request(session, window))
                .join()
                .unwrap(),
            OK
        );
    }
    if c.fail {
        FAILED
    } else {
        OK
    }
}
fn dispatch(c: &Context) -> RedrawResult {
    unsafe { nh_redraw_dispatch(c.session, c.window, Some(redraw), c as *const _ as usize) }
}
fn session() -> SessionHandle {
    let s = nh_session_create(Config {
        version: VERSION,
        size: std::mem::size_of::<Config>() as u32,
        reserved: 0,
    });
    assert_eq!(s.status, OK);
    s.handle
}
#[test]
fn typed_scopes_coalescing_failure_reentry_and_close() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let h = session();
    let other = session();
    let generic = nh_object_create(h).handle;
    let doc = nh_document_create(h);
    assert_eq!(doc.status, OK);
    assert_eq!(nh_window_create(other, doc.handle).status, STALE);
    let bad_doc = DocumentHandle {
        slot: generic.slot,
        generation: generic.generation,
    };
    assert_eq!(nh_window_create(h, bad_doc).status, STALE);
    let window = nh_window_create(h, doc.handle);
    assert_eq!(window.status, OK);
    let mut c = Context {
        session: h,
        doc: doc.handle,
        window: window.handle,
        resubmit: false,
        fail: false,
    };
    assert_eq!(dispatch(&c).delivered, 0);
    let forged = ObjectHandle {
        slot: window.handle.slot,
        generation: window.handle.generation,
    };
    let event = Event {
        version: VERSION,
        size: std::mem::size_of::<Event>() as u32,
        object: forged,
        kind: 1,
        reserved: 0,
        payload: 0,
    };
    assert_eq!(nh_dispatch(h, event), STALE);
    assert_eq!(nh_task_submit(h, event).status, STALE);
    assert_eq!(nh_object_invalidate(h, forged), STALE);
    assert_eq!(
        nh_redraw_request(
            h,
            WindowHandle {
                slot: doc.handle.slot,
                generation: doc.handle.generation
            }
        ),
        STALE
    );
    assert_eq!(
        nh_document_invalidate(
            h,
            DocumentHandle {
                slot: window.handle.slot,
                generation: window.handle.generation
            }
        ),
        STALE
    );
    assert_eq!(nh_redraw_request(other, window.handle), STALE);
    for _ in 0..1000 {
        assert_eq!(nh_redraw_request(h, window.handle), OK);
    }
    assert_eq!(
        unsafe { nh_redraw_dispatch(h, window.handle, None, 0) }.status,
        MALFORMED
    );
    assert_eq!((dispatch(&c).status, CALLS.load(Ordering::SeqCst)), (OK, 1));
    assert_eq!(dispatch(&c).delivered, 0);
    c.fail = true;
    assert_eq!(nh_redraw_request(h, window.handle), OK);
    assert_eq!(
        (dispatch(&c).status, CALLS.load(Ordering::SeqCst)),
        (FAILED, 2)
    );
    c.fail = false;
    assert_eq!(
        (dispatch(&c).delivered, CALLS.load(Ordering::SeqCst)),
        (1, 3)
    );
    assert_eq!(dispatch(&c).delivered, 0);
    c.resubmit = true;
    assert_eq!(nh_redraw_request(h, window.handle), OK);
    assert_eq!(dispatch(&c).delivered, 1);
    c.resubmit = false;
    assert_eq!(
        (dispatch(&c).delivered, CALLS.load(Ordering::SeqCst)),
        (1, 5)
    );
    assert_eq!(dispatch(&c).delivered, 0);
    assert_eq!(nh_redraw_request(h, window.handle), OK);
    assert_eq!(nh_window_invalidate(h, window.handle), OK);
    assert_eq!(dispatch(&c).status, STALE);
    assert_eq!(nh_redraw_request(h, window.handle), STALE);
    let fresh = nh_window_create(h, doc.handle);
    assert_eq!(fresh.status, OK);
    assert_eq!(fresh.handle.slot, window.handle.slot);
    assert_ne!(fresh.handle.generation, window.handle.generation);
    let second = nh_window_create(h, doc.handle);
    assert_eq!(second.status, OK);
    assert_eq!(nh_redraw_request(h, fresh.handle), OK);
    assert_eq!(nh_redraw_request(h, second.handle), OK);
    assert_eq!(nh_document_invalidate(h, doc.handle), OK);
    assert_eq!(nh_redraw_request(h, fresh.handle), STALE);
    assert_eq!(nh_redraw_request(h, second.handle), STALE);
    assert_eq!(nh_window_create(h, doc.handle).status, STALE);
    let new_doc = nh_document_create(h);
    assert_eq!(new_doc.status, OK);
    let new_window = nh_window_create(h, new_doc.handle);
    assert_eq!(new_window.status, OK);
    c.doc = new_doc.handle;
    c.window = new_window.handle;
    assert_eq!(nh_redraw_request(h, c.window), OK);
    assert_eq!(nh_tasks_close(h), OK);
    assert_eq!(dispatch(&c).status, CLOSED);
    assert_eq!(nh_redraw_request(h, c.window), CLOSED);
    assert_eq!(nh_document_create(h).status, CLOSED);
    assert_eq!(nh_session_destroy(h), OK);
    assert_eq!(dispatch(&c).status, STALE);
    assert_eq!(nh_session_destroy(other), OK);

    let h = session();
    for _ in 0..64 {
        assert_eq!(nh_document_create(h).status, OK);
    }
    assert_eq!(nh_document_create(h).status, CAPACITY);
    assert_eq!(nh_session_destroy(h), OK);
}

#[test]
fn multi_window_document_cascade_and_closed_session_refusals() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    static SIBLING_CALLS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn count_redraw(_: usize, _: WindowHandle) -> i32 {
        SIBLING_CALLS.fetch_add(1, Ordering::SeqCst);
        OK
    }

    let h = session();
    let doc = nh_document_create(h);
    assert_eq!(doc.status, OK);
    let w1 = nh_window_create(h, doc.handle);
    let w2 = nh_window_create(h, doc.handle);
    assert_eq!((w1.status, w2.status), (OK, OK));
    assert_eq!(nh_redraw_request(h, w1.handle), OK);
    assert_eq!(nh_redraw_request(h, w2.handle), OK);

    // Invalidating one window leaves sibling window and its pending redraw intact.
    assert_eq!(nh_window_invalidate(h, w1.handle), OK);
    assert_eq!(nh_redraw_request(h, w1.handle), STALE);
    let r2 = unsafe { nh_redraw_dispatch(h, w2.handle, Some(count_redraw), 0) };
    assert_eq!((r2.status, r2.delivered), (OK, 1));
    assert_eq!(SIBLING_CALLS.load(Ordering::SeqCst), 1);

    // Closing the session clears pending redraws and refuses new window creation on live doc.
    assert_eq!(nh_redraw_request(h, w2.handle), OK);
    assert_eq!(nh_tasks_close(h), OK);
    assert_eq!(nh_window_create(h, doc.handle).status, CLOSED);
    assert_eq!(
        unsafe { nh_redraw_dispatch(h, w2.handle, Some(count_redraw), 0) }.status,
        CLOSED
    );
    // Document invalidation still succeeds on a closed session and cascades to w2.
    assert_eq!(nh_document_invalidate(h, doc.handle), OK);
    assert_eq!(nh_window_create(h, doc.handle).status, STALE);
    assert_eq!(nh_window_invalidate(h, w2.handle), STALE);
    assert_eq!(SIBLING_CALLS.load(Ordering::SeqCst), 1);
    assert_eq!(nh_session_destroy(h), OK);
}
