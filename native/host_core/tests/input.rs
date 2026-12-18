use narwhal_host_core::{input::*, scheduler::*, services::*, *};
use std::sync::Mutex;

struct Probe {
    id: u32,
    handle_code: u32,
    answer: u32,
    log: &'static Mutex<Vec<(u32, u32, u32)>>,
    reentry: Option<(SessionHandle, SessionHandle, WindowHandle, CallbackHandle)>,
    reentry_results: Mutex<Vec<i32>>,
    text: Mutex<Vec<u8>>,
}
static LOG: Mutex<Vec<(u32, u32, u32)>> = Mutex::new(Vec::new());
static TEST_SERIAL: Mutex<()> = Mutex::new(());
unsafe extern "C" fn probe(data: usize, e: InputEvent) -> u32 {
    let p = unsafe { &*(data as *const Probe) };
    p.log.lock().unwrap().push((p.id, e.code, e.flags));
    *p.text.lock().unwrap() = e.text[..e.text_len as usize].to_vec();
    if let Some((own, other, window, cb)) = p.reentry {
        let mut fresh = e;
        fresh.flags = 0;
        let other_doc = nh_document_create(other).handle;
        let other_window = nh_window_create(other, other_doc).handle;
        let mut elsewhere = key(other_window, 'K' as u32);
        elsewhere.flags = 0;
        *p.reentry_results.lock().unwrap() = vec![
            nh_input_dispatch(own, fresh).status,
            nh_input_capture(own, window, cb),
            nh_input_release(own, window, cb),
            nh_input_unregister(own, cb),
            nh_window_invalidate(own, window),
            nh_session_destroy(own),
            nh_input_dispatch(other, elsewhere).status,
        ];
    }
    if e.code == p.handle_code {
        p.answer
    } else {
        PASS
    }
}
fn probe_ctx(id: u32, handle_code: u32) -> &'static Probe {
    probe_answer(id, handle_code, HANDLED)
}
fn probe_answer(id: u32, handle_code: u32, answer: u32) -> &'static Probe {
    Box::leak(Box::new(Probe {
        id,
        handle_code,
        answer,
        log: &LOG,
        reentry: None,
        reentry_results: Mutex::new(Vec::new()),
        text: Mutex::new(Vec::new()),
    }))
}
fn register(s: SessionHandle, p: &'static Probe) -> CallbackHandle {
    let r = unsafe { nh_input_register(s, Some(probe), p as *const Probe as usize) };
    assert_eq!(r.status, OK);
    r.handle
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
fn event(window: WindowHandle, kind: u32, value: u32, code: u32) -> InputEvent {
    InputEvent {
        version: VERSION,
        size: std::mem::size_of::<InputEvent>() as u32,
        window,
        kind,
        value,
        code,
        x: 40,
        y: 50,
        ..InputEvent::default()
    }
}
fn key(window: WindowHandle, code: u32) -> InputEvent {
    event(window, KIND_KEY, VALUE_PRESS, code)
}
fn with_text(mut e: InputEvent, bytes: &[u8]) -> InputEvent {
    e.text = [0; TEXT_BYTES];
    e.text[..bytes.len()].copy_from_slice(bytes);
    e.text_len = bytes.len() as u32;
    e
}
fn take() -> Vec<(u32, u32, u32)> {
    std::mem::take(&mut *LOG.lock().unwrap())
}
fn send(s: SessionHandle, e: InputEvent) -> InputResult {
    nh_input_dispatch(s, e)
}

#[test]
fn layout_matches_c_header() {
    assert_eq!(std::mem::size_of::<InputEvent>(), 92);
    assert_eq!(std::mem::align_of::<InputEvent>(), 4);
    assert_eq!(std::mem::offset_of!(InputEvent, window), 8);
    assert_eq!(std::mem::offset_of!(InputEvent, kind), 16);
    assert_eq!(std::mem::offset_of!(InputEvent, flags), 36);
    assert_eq!(std::mem::offset_of!(InputEvent, x), 40);
    assert_eq!(std::mem::offset_of!(InputEvent, text_len), 48);
    assert_eq!(std::mem::offset_of!(InputEvent, text), 52);
    assert_eq!(std::mem::offset_of!(InputEvent, area), 60);
    assert_eq!(std::mem::offset_of!(InputEvent, area_index), 64);
    assert_eq!(std::mem::offset_of!(InputEvent, region), 68);
    assert_eq!(std::mem::offset_of!(InputEvent, region_x), 72);
    assert_eq!(std::mem::offset_of!(InputEvent, region_y), 76);
    assert_eq!(std::mem::offset_of!(InputEvent, region_width), 80);
    assert_eq!(std::mem::offset_of!(InputEvent, region_height), 84);
    assert_eq!(std::mem::offset_of!(InputEvent, reserved), 88);
    assert_eq!(std::mem::size_of::<InputResult>(), 12);
}

#[test]
fn validation_refuses_every_malformed_shape() {
    let w = WindowHandle {
        slot: 1,
        generation: 1,
    };
    let good = [
        key(w, 'A' as u32),
        key(w, '0' as u32),
        key(w, ' ' as u32),
        key(w, KEY_UNMAPPED),
        key(w, KEY_ESCAPE),
        key(w, KEY_F24),
        key(w, KEY_PAD_LAST),
        event(w, KIND_KEY, VALUE_RELEASE, 'A' as u32),
        event(w, KIND_KEY, VALUE_REPEAT, 'A' as u32),
        event(w, KIND_BUTTON, VALUE_PRESS, 1),
        event(w, KIND_BUTTON, VALUE_DOUBLE, BUTTON_LAST),
        event(w, KIND_MOTION, VALUE_NONE, 0),
        event(w, KIND_WHEEL, VALUE_PRESS, 1),
        event(w, KIND_WHEEL, VALUE_PRESS, WHEEL_LAST),
        event(w, KIND_FOCUS, VALUE_PRESS, 0),
        event(w, KIND_FOCUS, VALUE_RELEASE, 0),
        with_text(key(w, 'A' as u32), b"a"),
        with_text(key(w, KEY_UNMAPPED), "\u{e9}".as_bytes()),
        with_text(key(w, KEY_UNMAPPED), "\u{20ac}".as_bytes()),
        with_text(key(w, KEY_UNMAPPED), "\u{1f600}".as_bytes()),
        with_text(event(w, KIND_KEY, VALUE_REPEAT, 'A' as u32), b"a"),
    ];
    for e in good {
        assert_eq!(validate(&e), OK, "{e:?}");
    }
    let mut versioned = key(w, 'A' as u32);
    versioned.version = 2;
    assert_eq!(validate(&versioned), VERSION_MISMATCH);
    let mutate = |f: &dyn Fn(&mut InputEvent)| {
        let mut e = key(w, 'A' as u32);
        f(&mut e);
        e
    };
    let bad = [
        mutate(&|e| e.size = 60),
        mutate(&|e| e.reserved = 1),
        mutate(&|e| e.flags = FLAG_FOCUSED),
        mutate(&|e| e.modifiers = 32),
        mutate(&|e| e.text_len = 9),
        mutate(&|e| e.text[3] = b'x'),
        mutate(&|e| e.kind = 0),
        mutate(&|e| e.kind = 6),
        mutate(&|e| e.code = 'a' as u32),
        mutate(&|e| e.code = 0x200),
        mutate(&|e| e.value = VALUE_DOUBLE),
        mutate(&|e| e.value = VALUE_NONE),
        with_text(event(w, KIND_KEY, VALUE_RELEASE, 'A' as u32), b"a"),
        with_text(event(w, KIND_BUTTON, VALUE_PRESS, 1), b"a"),
        with_text(key(w, 'A' as u32), &[0xC3]),
        with_text(key(w, 'A' as u32), &[0xED, 0xA0, 0x80]),
        with_text(key(w, 'A' as u32), b"ab"),
        with_text(key(w, 'A' as u32), b"\n"),
        with_text(key(w, 'A' as u32), &[0]),
        event(w, KIND_BUTTON, VALUE_PRESS, 0),
        event(w, KIND_BUTTON, VALUE_PRESS, BUTTON_LAST + 1),
        event(w, KIND_BUTTON, VALUE_REPEAT, 1),
        event(w, KIND_MOTION, VALUE_PRESS, 0),
        event(w, KIND_MOTION, VALUE_NONE, 1),
        event(w, KIND_WHEEL, VALUE_RELEASE, 1),
        event(w, KIND_WHEEL, VALUE_PRESS, WHEEL_LAST + 1),
        event(w, KIND_FOCUS, VALUE_PRESS, 1),
        event(w, KIND_FOCUS, VALUE_NONE, 0),
    ];
    for e in bad {
        assert_eq!(validate(&e), MALFORMED, "{e:?}");
    }
    let mut modifiers = key(w, 'A' as u32);
    modifiers.modifiers = MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_META | MOD_HYPER;
    assert_eq!(validate(&modifiers), OK);
}

#[test]
fn routing_capture_focus_lifetime_fence_and_close() {
    let _serial = TEST_SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    take();
    let s = session();
    let other = session();
    let doc = nh_document_create(s).handle;
    let w1 = nh_window_create(s, doc).handle;
    let w2 = nh_window_create(s, doc).handle;
    assert_eq!(unsafe { nh_input_register(s, None, 0) }.status, MALFORMED);
    // Unregistered session: nothing delivered, but the event is still valid.
    assert_eq!(
        send(s, key(w1, 'X' as u32)),
        InputResult {
            status: OK,
            handled: 0,
            delivered: 0
        }
    );
    let a = register(s, probe_ctx(1, 0xFFFF));
    let b = register(s, probe_ctx(2, 'Q' as u32));
    assert_eq!(send(s, key(w1, 'X' as u32)).delivered, 2);
    assert_eq!(take(), vec![(1, 'X' as u32, 0), (2, 'X' as u32, 0)]);
    let handled = send(s, key(w1, 'Q' as u32));
    assert_eq!(
        (handled.status, handled.handled, handled.delivered),
        (OK, 1, 2)
    );
    take();

    // Unicode text is delivered byte-exact to every callback.
    let pa = probe_ctx(9, 0xFFFF);
    let text_cb = register(s, pa);
    let euro = with_text(key(w1, KEY_UNMAPPED), "\u{20ac}".as_bytes());
    assert_eq!(send(s, euro).status, OK);
    assert_eq!(*pa.text.lock().unwrap(), "\u{20ac}".as_bytes());
    assert_eq!(nh_input_unregister(s, text_cb), OK);
    assert_eq!(nh_input_unregister(s, text_cb), STALE);
    take();

    // Casted generic/document handles are not windows; other sessions cannot route.
    let generic = nh_object_create(s).handle;
    let cast = WindowHandle {
        slot: generic.slot,
        generation: generic.generation,
    };
    assert_eq!(send(s, key(cast, 'X' as u32)).status, STALE);
    let doc_cast = WindowHandle {
        slot: doc.slot,
        generation: doc.generation,
    };
    assert_eq!(send(s, key(doc_cast, 'X' as u32)).status, STALE);
    assert_eq!(send(other, key(w1, 'X' as u32)).status, STALE);
    assert_eq!(nh_input_capture(s, cast, a), STALE);
    assert_eq!(nh_input_capture(other, w1, a), STALE);
    let mut bad = key(w1, 'X' as u32);
    bad.flags = FLAG_CAPTURED;
    assert_eq!(send(s, bad).status, MALFORMED);
    assert!(take().is_empty());

    // Capture: the capturing callback is offered first and flagged; others follow.
    let c = register(s, probe_ctx(3, KEY_F24));
    assert_eq!(nh_input_capture(s, w1, c), OK);
    assert_eq!(nh_input_capture(s, w1, c), MALFORMED);
    let consumed = send(s, key(w1, KEY_F24));
    assert_eq!((consumed.handled, consumed.delivered), (1, 1));
    assert_eq!(take(), vec![(3, KEY_F24, FLAG_CAPTURED)]);
    assert_eq!(send(s, key(w1, 'X' as u32)).delivered, 3);
    assert_eq!(
        take(),
        vec![
            (3, 'X' as u32, FLAG_CAPTURED),
            (1, 'X' as u32, 0),
            (2, 'X' as u32, 0)
        ]
    );
    // Capture is per window.
    assert_eq!(send(s, key(w2, 'X' as u32)).delivered, 3);
    assert_eq!(
        take(),
        vec![(1, 'X' as u32, 0), (2, 'X' as u32, 0), (3, 'X' as u32, 0)]
    );
    // Nested capture: newest first, then older captures, then the rest.
    let d = register(s, probe_ctx(4, 0xFFFF));
    assert_eq!(nh_input_capture(s, w1, d), OK);
    send(s, key(w1, 'X' as u32));
    assert_eq!(
        take().iter().map(|t| (t.0, t.2)).collect::<Vec<_>>(),
        vec![(4, FLAG_CAPTURED), (3, FLAG_CAPTURED), (1, 0), (2, 0)]
    );
    assert_eq!(nh_input_release(s, w1, d), OK);
    assert_eq!(nh_input_release(s, w1, d), STALE);
    send(s, key(w1, 'X' as u32));
    assert_eq!(
        take().iter().map(|t| t.0).collect::<Vec<_>>(),
        vec![3, 1, 2, 4]
    );
    // Unregistering a capturing callback ends its capture.
    assert_eq!(nh_input_unregister(s, c), OK);
    send(s, key(w1, 'X' as u32));
    assert_eq!(
        take(),
        vec![(1, 'X' as u32, 0), (2, 'X' as u32, 0), (4, 'X' as u32, 0)]
    );
    assert_eq!(nh_input_release(s, w1, c), STALE);

    // Focus: gain sets FOCUSED on that window only; another gain moves it; loss
    // of a window that does not hold focus changes nothing.
    send(s, event(w1, KIND_FOCUS, VALUE_PRESS, 0));
    assert!(take().iter().all(|t| t.2 == FLAG_FOCUSED));
    send(s, key(w2, 'X' as u32));
    assert!(take().iter().all(|t| t.2 == 0));
    send(s, event(w2, KIND_FOCUS, VALUE_PRESS, 0));
    take();
    send(s, event(w1, KIND_FOCUS, VALUE_RELEASE, 0));
    assert!(take().iter().all(|t| t.2 == 0));
    send(s, key(w2, 'X' as u32));
    assert!(take().iter().all(|t| t.2 == FLAG_FOCUSED));
    send(s, event(w2, KIND_FOCUS, VALUE_RELEASE, 0));
    assert!(take().iter().all(|t| t.2 == 0));
    send(s, key(w2, 'X' as u32));
    assert!(take().iter().all(|t| t.2 == 0));
    // Focus loss does not drop capture; the loss event reaches the capturer.
    assert_eq!(nh_input_capture(s, w2, d), OK);
    send(s, event(w2, KIND_FOCUS, VALUE_PRESS, 0));
    send(s, event(w2, KIND_FOCUS, VALUE_RELEASE, 0));
    assert_eq!(
        take().iter().filter(|t| t.2 & FLAG_CAPTURED != 0).count(),
        2
    );

    // Window invalidation ends capture and focus; the reused slot starts clean.
    send(s, event(w2, KIND_FOCUS, VALUE_PRESS, 0));
    take();
    assert_eq!(nh_window_invalidate(s, w2), OK);
    assert_eq!(send(s, key(w2, 'X' as u32)).status, STALE);
    let w3 = nh_window_create(s, doc).handle;
    assert_eq!(w3.slot, w2.slot);
    send(s, key(w3, 'X' as u32));
    assert!(take().iter().all(|t| t.2 == 0));
    // Document invalidation ends captures of all its windows.
    assert_eq!(nh_input_capture(s, w1, d), OK);
    assert_eq!(nh_document_invalidate(s, doc), OK);
    assert_eq!(nh_input_release(s, w1, d), STALE);
    let doc2 = nh_document_create(s).handle;
    let w4 = nh_window_create(s, doc2).handle;
    send(s, key(w4, 'X' as u32));
    assert!(take().iter().all(|t| t.2 == 0));

    // Capture depth bound.
    let mut stack = Vec::new();
    for i in 0..CAPTURE_DEPTH {
        let h = register(s, probe_ctx(100 + i as u32, 0xFFFF));
        assert_eq!(nh_input_capture(s, w4, h), OK);
        stack.push(h);
    }
    let extra = register(s, probe_ctx(200, 0xFFFF));
    assert_eq!(nh_input_capture(s, w4, extra), CAPACITY);
    for h in stack.into_iter().chain([extra]) {
        assert_eq!(nh_input_unregister(s, h), OK);
    }

    // An invalid callback answer is never consumption, stops delivery, and clears
    // the fence.
    let rogue = register(s, probe_answer(5, 'R' as u32, 7));
    assert_eq!(nh_input_capture(s, w4, rogue), OK);
    let failed = send(s, key(w4, 'R' as u32));
    assert_eq!(
        (failed.status, failed.handled, failed.delivered),
        (FAILED, 0, 1)
    );
    take();
    assert_eq!(send(s, key(w4, 'X' as u32)).status, OK);
    assert_eq!(nh_input_unregister(s, rogue), OK);
    take();

    // Fence: during delivery the active session refuses every mutation and
    // nested dispatch with BUSY; another session still routes.
    let reentrant = Box::leak(Box::new(Probe {
        id: 6,
        handle_code: 0xFFFF,
        answer: PASS,
        log: &LOG,
        reentry: Some((s, other, w4, a)),
        reentry_results: Mutex::new(Vec::new()),
        text: Mutex::new(Vec::new()),
    }));
    let r = register(s, reentrant);
    assert_eq!(send(s, key(w4, 'X' as u32)).status, OK);
    assert_eq!(
        *reentrant.reentry_results.lock().unwrap(),
        vec![BUSY, BUSY, BUSY, BUSY, BUSY, BUSY, OK]
    );
    assert_eq!(nh_input_unregister(s, r), OK);
    take();

    // Capacity of input callbacks is separate from scalar callbacks but bounded.
    let mut many = Vec::new();
    loop {
        let r =
            unsafe { nh_input_register(s, Some(probe), probe_ctx(7, 0) as *const Probe as usize) };
        if r.status != OK {
            assert_eq!(r.status, CAPACITY);
            break;
        }
        many.push(r.handle);
    }
    assert_eq!(many.len() + 3, 32); // a, b and d remain registered
    for h in many {
        assert_eq!(nh_input_unregister(s, h), OK);
    }

    // Close rejects dispatch and capture; destroy invalidates everything.
    assert_eq!(nh_tasks_close(s), OK);
    assert_eq!(send(s, key(w4, 'X' as u32)).status, CLOSED);
    assert_eq!(nh_input_capture(s, w4, a), CLOSED);
    assert_eq!(nh_session_destroy(s), OK);
    assert_eq!(send(s, key(w4, 'X' as u32)).status, STALE);
    assert_eq!(nh_input_unregister(s, b), STALE);
    assert_eq!(nh_session_destroy(other), OK);
}

unsafe extern "C" fn scalar_noop(_: usize, _: Event) {}

#[test]
fn reregistration_invalid_handles_reentrancy_and_zero_leaks() {
    let _serial = TEST_SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    take();
    let s = session();
    let other = session();
    let doc = nh_document_create(s).handle;
    let w1 = nh_window_create(s, doc).handle;

    // Invalid handles: default/zero, out-of-range slot, wrong generation,
    // cross-session handle, and a scalar CallbackHandle from nh_callback_register.
    let zero = CallbackHandle::default();
    let oob = CallbackHandle {
        slot: 999,
        generation: 1,
    };
    let scalar_cb = unsafe { nh_callback_register(s, Some(scalar_noop), 0) }.handle;
    let other_cb = register(other, probe_ctx(901, 0xFFFF));
    for bad in [zero, oob, scalar_cb, other_cb] {
        assert_eq!(nh_input_unregister(s, bad), STALE);
        assert_eq!(nh_input_capture(s, w1, bad), STALE);
        assert_eq!(nh_input_release(s, w1, bad), STALE);
    }
    assert_eq!(nh_callback_unregister(s, scalar_cb), OK);
    assert_eq!(nh_input_unregister(other, other_cb), OK);

    // Re-registration after unregister reuses slot with strictly advancing generation,
    // rejects double-unregister and old-generation handles, and leaks no captures.
    let first = register(s, probe_ctx(301, KEY_ENTER));
    assert_eq!(nh_input_capture(s, w1, first), OK);
    assert_eq!(send(s, key(w1, KEY_ENTER)).handled, 1);
    assert_eq!(take(), vec![(301, KEY_ENTER, FLAG_CAPTURED)]);

    assert_eq!(nh_input_unregister(s, first), OK);
    assert_eq!(nh_input_unregister(s, first), STALE);
    assert_eq!(nh_input_capture(s, w1, first), STALE);
    assert_eq!(nh_input_release(s, w1, first), STALE);

    let reloaded = register(s, probe_ctx(302, KEY_TAB));
    assert_eq!(reloaded.slot, first.slot);
    assert!(reloaded.generation > first.generation);
    // Old handle stays stale even though the slot is now live again.
    assert_eq!(nh_input_unregister(s, first), STALE);
    assert_eq!(nh_input_capture(s, w1, first), STALE);
    // Reloaded callback did NOT inherit the old callback's capture.
    assert_eq!(send(s, key(w1, KEY_TAB)).handled, 1);
    assert_eq!(take(), vec![(302, KEY_TAB, 0)]);

    // Reentrancy during dispatch: all same-session mutations (including input_register)
    // return BUSY; after dispatch completes, the fence clears and mutations succeed.
    struct ReenterAll {
        own: SessionHandle,
        other: SessionHandle,
        window: WindowHandle,
        cb: CallbackHandle,
        results: Mutex<Vec<i32>>,
    }
    unsafe extern "C" fn reenter_all(data: usize, e: InputEvent) -> u32 {
        let ctx = unsafe { &*(data as *const ReenterAll) };
        let mut clean = e;
        clean.flags = 0;
        let other_reg = unsafe { nh_input_register(ctx.other, Some(probe), 0) };
        let other_unreg = if other_reg.status == OK {
            nh_input_unregister(ctx.other, other_reg.handle)
        } else {
            other_reg.status
        };
        *ctx.results.lock().unwrap() = vec![
            unsafe { nh_input_register(ctx.own, Some(probe), 0) }.status,
            nh_input_unregister(ctx.own, ctx.cb),
            nh_input_capture(ctx.own, ctx.window, ctx.cb),
            nh_input_release(ctx.own, ctx.window, ctx.cb),
            nh_input_dispatch(ctx.own, clean).status,
            nh_window_invalidate(ctx.own, ctx.window),
            nh_document_invalidate(
                ctx.own,
                DocumentHandle {
                    slot: 1,
                    generation: 1,
                },
            ),
            nh_tasks_close(ctx.own),
            nh_session_destroy(ctx.own),
            other_reg.status,
            other_unreg,
        ];
        PASS
    }
    let ctx = Box::leak(Box::new(ReenterAll {
        own: s,
        other,
        window: w1,
        cb: reloaded,
        results: Mutex::new(Vec::new()),
    }));
    let reenter_cb =
        unsafe { nh_input_register(s, Some(reenter_all), ctx as *const ReenterAll as usize) };
    assert_eq!(reenter_cb.status, OK);
    assert_eq!(send(s, key(w1, 'A' as u32)).status, OK);
    take();
    assert_eq!(
        *ctx.results.lock().unwrap(),
        vec![BUSY, BUSY, BUSY, BUSY, BUSY, BUSY, BUSY, BUSY, BUSY, OK, OK]
    );
    assert_eq!(nh_input_unregister(s, reenter_cb.handle), OK);
    assert_eq!(nh_input_unregister(s, reloaded), OK);

    // Repeated install / capture / window-close / file-load / reload cycles must leak
    // zero callback slots, capture slots, or focus state.
    let mut active_doc = doc;
    let mut active_win = w1;
    for round in 0..40u32 {
        let h = register(s, probe_ctx(400 + round, KEY_ESCAPE));
        assert_eq!(nh_input_capture(s, active_win, h), OK);
        assert_eq!(
            send(s, event(active_win, KIND_FOCUS, VALUE_PRESS, 0)).status,
            OK
        );
        take();
        if round % 2 == 0 {
            // Window close invalidates window and drops its capture + focus.
            assert_eq!(nh_window_invalidate(s, active_win), OK);
            active_win = nh_window_create(s, active_doc).handle;
        } else {
            // File load invalidates document and all its windows.
            assert_eq!(nh_document_invalidate(s, active_doc), OK);
            active_doc = nh_document_create(s).handle;
            active_win = nh_window_create(s, active_doc).handle;
        }
        assert_eq!(nh_input_release(s, active_win, h), STALE);
        assert_eq!(nh_input_unregister(s, h), OK);
    }

    // All 32 input callback slots and all CAPTURE_DEPTH slots must still be free.
    let mut full = Vec::new();
    for i in 0..32u32 {
        let h = register(s, probe_ctx(500 + i, 0xFFFF));
        if (i as usize) < CAPTURE_DEPTH {
            assert_eq!(nh_input_capture(s, active_win, h), OK);
        }
        full.push(h);
    }
    assert_eq!(
        unsafe { nh_input_register(s, Some(probe), 0) }.status,
        CAPACITY
    );
    for h in full {
        assert_eq!(nh_input_unregister(s, h), OK);
    }

    // Shutdown: close + destroy leaves no live handles.
    assert_eq!(nh_tasks_close(s), OK);
    assert_eq!(nh_session_destroy(s), OK);
    assert_eq!(nh_session_destroy(other), OK);
}

static REGION_SEEN: Mutex<Option<InputEvent>> = Mutex::new(None);
unsafe extern "C" fn region_probe(_: usize, e: InputEvent) -> u32 {
    *REGION_SEEN.lock().unwrap() = Some(e);
    PASS
}
#[test]
fn region_fields_are_validated_and_delivered_unchanged() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let s = session();
    let doc = nh_document_create(s).handle;
    let w = nh_window_create(s, doc).handle;
    assert_eq!(
        unsafe { nh_input_register(s, Some(region_probe), 0) }.status,
        OK
    );
    let mut e = event(w, KIND_BUTTON, VALUE_PRESS, 1);
    e.area = AREA_INFO;
    e.area_index = 3;
    e.region = REGION_MAIN;
    e.region_x = 12;
    e.region_y = 7;
    e.region_width = 300;
    e.region_height = 40;
    assert_eq!(validate(&e), OK);
    assert_eq!(send(s, e).status, OK);
    let got = REGION_SEEN.lock().unwrap().take().expect("delivered");
    assert_eq!(
        (
            got.area,
            got.area_index,
            got.region,
            got.region_x,
            got.region_y
        ),
        (AREA_INFO, 3, REGION_MAIN, 12, 7)
    );
    assert_eq!((got.region_width, got.region_height), (300, 40));
    let bad: [&dyn Fn(&mut InputEvent); 9] = [
        &|e| e.area = 9,
        &|e| e.region = 7,
        &|e| e.area_index = 0,
        &|e| e.region_width = 0,
        &|e| e.region_x = 300,
        &|e| e.region_y = -1,
        &|e| e.region = REGION_NONE,
        &|e| e.area = AREA_NONE,
        &|e| e.reserved = 1,
    ];
    for (i, mutate) in bad.iter().enumerate() {
        let mut m = e;
        mutate(&mut m);
        assert_eq!(validate(&m), MALFORMED, "mutation {i}");
        assert_eq!(send(s, m).status, MALFORMED, "dispatch {i}");
    }
    let mut none = event(w, KIND_MOTION, VALUE_NONE, 0);
    none.area = AREA_OTHER;
    none.area_index = 1;
    assert_eq!(
        validate(&none),
        OK,
        "an area without a region is a valid shape"
    );
    assert_eq!(nh_session_destroy(s), OK);
}
