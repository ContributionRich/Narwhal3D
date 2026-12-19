use narwhal_host_sdk::{
    abi_config, abi_event, run_conformance_suite, AbsentRuntimeBackend, Event, EventHandler,
    FakeHost, FaultPolicy, HostCoreBackend, HostSession, NormalizedInput, ObjectHandle, SdkError,
    TraceOp, KIND_CUSTOM_MIN, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// host_core keeps ONE process-wide registry and its API entry uses `try_lock`, so brief
/// contention returns BUSY by contract (native/host_core/README.md, "API entry uses
/// try_lock"). Two tests driving the real backend on parallel test threads therefore see
/// each other's registry operations as BUSY. They take this lock so they never overlap;
/// FakeHost tests stay parallel.
static REAL_HOST_CORE: Mutex<()> = Mutex::new(());

fn real_host_core() -> std::sync::MutexGuard<'static, ()> {
    REAL_HOST_CORE.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug)]
struct DropTracker {
    dropped: Arc<AtomicBool>,
    count: usize,
}

impl Drop for DropTracker {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

impl EventHandler for DropTracker {
    fn on_event(
        &mut self,
        _object: ObjectHandle,
        _input: Result<NormalizedInput, SdkError>,
        _raw: Event,
    ) {
        self.count += 1;
    }
}

#[test]
fn conformance_suite_passes_against_fake_host() {
    let host = FakeHost::default();
    let report = run_conformance_suite(&host).expect("fake host conformance should pass");
    assert_eq!(report.checks_passed, 11);
}

#[test]
fn conformance_suite_passes_against_real_host_core() {
    let _serial = real_host_core();
    let backend = HostCoreBackend;
    let report = run_conformance_suite(&backend).expect("real host_core conformance should pass");
    assert_eq!(report.checks_passed, 11);
}

#[test]
fn absent_runtime_backend_refuses_explicitly() {
    let absent = AbsentRuntimeBackend;
    assert_eq!(
        HostSession::open(&absent).err(),
        Some(SdkError::AbsentRuntime)
    );
    assert_eq!(
        HostSession::open_with_config(&absent, abi_config()).err(),
        Some(SdkError::AbsentRuntime)
    );

    // Runtime becoming unavailable mid-session also fails explicitly without panic.
    let host = FakeHost::default();
    let session = HostSession::open(&host).unwrap();
    host.set_policy(|p| p.available = false);
    assert_eq!(session.create_object(), Err(SdkError::AbsentRuntime));
    assert_eq!(session.create_document(), Err(SdkError::AbsentRuntime));
    assert_eq!(session.pump_tasks(1), Err(SdkError::AbsentRuntime));
    assert_eq!(session.close_tasks(), Err(SdkError::AbsentRuntime));
    let (session, err) = session
        .close_and_destroy()
        .expect_err("absent runtime close_and_destroy must fail");
    assert_eq!(err, SdkError::AbsentRuntime);
    // Restore availability so teardown cleans up cleanly.
    host.set_policy(|p| p.available = true);
    session.close_and_destroy().map_err(|(_, e)| e).unwrap();
}

#[test]
fn fake_host_enforces_capacity_limits_at_every_bound() {
    let host = FakeHost::new(FaultPolicy {
        max_sessions: 2,
        max_objects: 2,
        max_callbacks: 2,
        max_tasks: 2,
        ..FaultPolicy::default()
    });

    let s1 = HostSession::open(&host).unwrap();
    let s2 = HostSession::open(&host).unwrap();
    assert_eq!(HostSession::open(&host).err(), Some(SdkError::Capacity));

    let o1 = s1.create_object().unwrap();
    let _o2 = s1.create_object().unwrap();
    assert_eq!(s1.create_object(), Err(SdkError::Capacity));

    let dropped_a = Arc::new(AtomicBool::new(false));
    let dropped_b = Arc::new(AtomicBool::new(false));
    let dropped_c = Arc::new(AtomicBool::new(false));
    let c1 = s1
        .register_handler(DropTracker {
            dropped: dropped_a.clone(),
            count: 0,
        })
        .unwrap();
    let c2 = s1
        .register_handler(DropTracker {
            dropped: dropped_b.clone(),
            count: 0,
        })
        .unwrap();
    // Third registration fails with Capacity and must immediately drop the rejected handler.
    assert_eq!(
        s1.register_handler(DropTracker {
            dropped: dropped_c.clone(),
            count: 0,
        })
        .err(),
        Some(SdkError::Capacity)
    );
    assert!(dropped_c.load(Ordering::SeqCst));
    assert!(!dropped_a.load(Ordering::SeqCst));
    assert!(!dropped_b.load(Ordering::SeqCst));

    let tick = NormalizedInput::ScheduledTick {
        tag: 7,
        sequence: 1,
    };
    let t1 = s1.submit_input(o1, tick).unwrap();
    let t2 = s1.submit_input(o1, tick).unwrap();
    assert_eq!(s1.submit_input(o1, tick), Err(SdkError::Capacity));

    assert_eq!(s1.pump_tasks(2), Ok(2));
    // Terminal receipts still occupy capacity until explicitly released.
    assert_eq!(s1.submit_input(o1, tick), Err(SdkError::Capacity));
    assert_eq!(s1.release_task(t1), Ok(()));
    assert_eq!(s1.release_task(t2), Ok(()));

    let h1 = c1.unregister().map_err(|(_, e)| e).unwrap();
    assert_eq!(h1.count, 2);
    drop(h1);
    assert!(dropped_a.load(Ordering::SeqCst));
    let _ = c2.unregister().map_err(|(_, e)| e).unwrap();
    assert!(dropped_b.load(Ordering::SeqCst));

    s1.close_and_destroy().map_err(|(_, e)| e).unwrap();
    s2.close_and_destroy().map_err(|(_, e)| e).unwrap();
}

#[test]
fn busy_drain_fence_retains_userdata_and_allows_clean_retry() {
    let host = FakeHost::default();
    let session = HostSession::open(&host).unwrap();
    let obj = session.create_object().unwrap();

    let dropped = Arc::new(AtomicBool::new(false));
    let reg = session
        .register_handler(DropTracker {
            dropped: dropped.clone(),
            count: 0,
        })
        .unwrap();

    // Inject BUSY on unregister: userdata must NOT be dropped.
    host.set_policy(|p| p.force_busy_on_unregister = true);
    let (reg, err) = reg.unregister().expect_err("expected BUSY on unregister");
    assert_eq!(err, SdkError::Busy);
    assert!(
        !dropped.load(Ordering::SeqCst),
        "BUSY must not free callback userdata"
    );

    // Handler still works while retained.
    session
        .dispatch_input(
            obj,
            NormalizedInput::Custom {
                kind: KIND_CUSTOM_MIN,
                payload: 123,
            },
        )
        .unwrap();

    // Clear BUSY and retry unregister cleanly.
    host.set_policy(|p| p.force_busy_on_unregister = false);
    let recovered = reg.unregister().map_err(|(_, e)| e).unwrap();
    assert_eq!(recovered.count, 1);
    drop(recovered);
    assert!(dropped.load(Ordering::SeqCst));

    // Inject BUSY on close_and_destroy: session remains intact for retry.
    host.set_policy(|p| p.force_busy_on_close = true);
    let (session, err) = session
        .close_and_destroy()
        .expect_err("expected BUSY on close");
    assert_eq!(err, SdkError::Busy);

    host.set_policy(|p| {
        p.force_busy_on_close = false;
        p.force_busy_on_destroy = true;
    });
    let (session, err) = session
        .close_and_destroy()
        .expect_err("expected BUSY on destroy");
    assert_eq!(err, SdkError::Busy);

    host.set_policy(|p| p.force_busy_on_destroy = false);
    session.close_and_destroy().map_err(|(_, e)| e).unwrap();
}

#[test]
fn fake_host_trace_verifies_ordered_teardown_and_poison_propagation() {
    let host = FakeHost::default();
    let session = HostSession::open(&host).unwrap();
    let obj = session.create_object().unwrap();
    let doc = session.create_document().unwrap();
    let _win = session.create_window(doc).unwrap();
    let reg = session
        .register_handler(DropTracker {
            dropped: Arc::new(AtomicBool::new(false)),
            count: 0,
        })
        .unwrap();

    host.clear_trace();
    let _ = reg.unregister().map_err(|(_, e)| e).unwrap();
    session.invalidate_document(doc).unwrap();
    session.invalidate_object(obj).unwrap();
    session.close_and_destroy().map_err(|(_, e)| e).unwrap();

    let ops: Vec<TraceOp> = host.trace().into_iter().map(|e| e.op).collect();
    assert_eq!(
        ops,
        vec![
            TraceOp::CallbackUnregister,
            TraceOp::DocumentInvalidate,
            TraceOp::ObjectInvalidate,
            TraceOp::TasksClose,
            TraceOp::SessionDestroy,
        ]
    );

    // Poisoned/failed registry propagates SdkError::Failed explicitly.
    host.set_policy(|p| p.force_failed_poison = true);
    assert_eq!(HostSession::open(&host).err(), Some(SdkError::Failed));

    // Forced ABI version mismatch propagates SdkError::VersionMismatch.
    host.set_policy(|p| {
        p.force_failed_poison = false;
        p.force_version_mismatch = true;
    });
    assert_eq!(
        HostSession::open(&host).err(),
        Some(SdkError::VersionMismatch)
    );
}

#[test]
fn normalized_input_codec_roundtrip_and_malformed_rejection() {
    let cases = [
        NormalizedInput::PointerMove {
            x_q4: -32768,
            y_q4: 32767,
            modifiers: MOD_SHIFT | MOD_ALT,
        },
        NormalizedInput::Button {
            code: 2,
            pressed: true,
            modifiers: MOD_CTRL,
        },
        NormalizedInput::Button {
            code: 0,
            pressed: false,
            modifiers: 0,
        },
        NormalizedInput::Key {
            key_code: 0x1002,
            pressed: true,
            repeat: true,
            modifiers: MOD_META,
        },
        NormalizedInput::ScheduledTick {
            tag: 42,
            sequence: 999_999,
        },
        NormalizedInput::Custom {
            kind: KIND_CUSTOM_MIN + 7,
            payload: u64::MAX,
        },
    ];
    for input in cases {
        let (kind, payload) = input.encode().expect("valid input should encode");
        let decoded = NormalizedInput::decode(kind, payload).expect("valid input should decode");
        assert_eq!(decoded, input);
    }

    // Invalid encodings and decodings must be rejected cleanly.
    assert_eq!(
        NormalizedInput::Custom {
            kind: 0,
            payload: 0
        }
        .encode(),
        Err(SdkError::Malformed)
    );
    assert_eq!(
        NormalizedInput::Custom {
            kind: 50,
            payload: 0
        }
        .encode(),
        Err(SdkError::Malformed)
    );
    assert_eq!(
        NormalizedInput::Key {
            key_code: 1,
            pressed: false,
            repeat: true,
            modifiers: 0,
        }
        .encode(),
        Err(SdkError::Malformed)
    );
    assert_eq!(
        NormalizedInput::PointerMove {
            x_q4: 0,
            y_q4: 0,
            modifiers: 1 << 15,
        }
        .encode(),
        Err(SdkError::Malformed)
    );
    assert_eq!(NormalizedInput::decode(0, 0), Err(SdkError::Malformed));
    assert_eq!(NormalizedInput::decode(50, 0), Err(SdkError::Malformed));
    assert_eq!(
        abi_event(ObjectHandle::default(), 0, 0).err(),
        Some(SdkError::Malformed)
    );
}

#[test]
fn dropped_busy_registration_suppresses_future_delivery_and_foreign_hosts_isolate_handles() {
    let host_a = FakeHost::default();
    let host_b = FakeHost::default();
    let session_a = HostSession::open(&host_a).unwrap();
    let session_b = HostSession::open(&host_b).unwrap();
    let obj_a = session_a.create_object().unwrap();
    let _obj_b = session_b.create_object().unwrap();

    // Separate FakeHost instances never collide on handle generations.
    assert_eq!(
        session_b.dispatch_input(
            obj_a,
            NormalizedInput::Custom {
                kind: KIND_CUSTOM_MIN,
                payload: 1,
            },
        ),
        Err(SdkError::Stale)
    );

    // Dropping a registration while BUSY suppresses future callback delivery.
    let delivered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    struct CounterHandler(Arc<std::sync::atomic::AtomicUsize>);
    impl EventHandler for CounterHandler {
        fn on_event(
            &mut self,
            _object: ObjectHandle,
            _input: Result<NormalizedInput, SdkError>,
            _raw: Event,
        ) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let reg = session_a
        .register_handler(CounterHandler(delivered.clone()))
        .unwrap();
    session_a
        .dispatch_input(
            obj_a,
            NormalizedInput::Custom {
                kind: KIND_CUSTOM_MIN,
                payload: 2,
            },
        )
        .unwrap();
    assert_eq!(delivered.load(Ordering::SeqCst), 1);

    host_a.set_policy(|p| p.force_busy_on_unregister = true);
    drop(reg);
    host_a.set_policy(|p| p.force_busy_on_unregister = false);
    session_a
        .dispatch_input(
            obj_a,
            NormalizedInput::Custom {
                kind: KIND_CUSTOM_MIN,
                payload: 3,
            },
        )
        .unwrap();
    assert_eq!(
        delivered.load(Ordering::SeqCst),
        1,
        "dropped registration must not deliver subsequent events"
    );

    // Redraw hook typed errors are preserved and trace records FAILED.
    let doc = session_a.create_document().unwrap();
    let win = session_a.create_window(doc).unwrap();
    session_a.request_redraw(win).unwrap();
    host_a.clear_trace();
    let err = session_a
        .dispatch_redraw(win, |_| Err(SdkError::Busy))
        .expect_err("hook error should propagate");
    assert_eq!(err, SdkError::Busy);
    let trace = host_a.trace();
    assert_eq!(trace.len(), 1);
    assert_eq!(trace[0].op, TraceOp::RedrawDispatch);
    assert_eq!(trace[0].status, narwhal_host_sdk::abi::FAILED);
    // Pending bit was preserved for retry.
    assert_eq!(session_a.dispatch_redraw(win, |_| Ok(())), Ok(true));

    session_a.close_and_destroy().map_err(|(_, e)| e).unwrap();
    session_b.close_and_destroy().map_err(|(_, e)| e).unwrap();
}

#[test]
fn review_codec_extremes_and_real_backend_scope_invalidation() {
    for x_q4 in [i16::MIN, -1, 0, i16::MAX] {
        for y_q4 in [i16::MIN, -1, 0, i16::MAX] {
            for modifiers in 0..=15 {
                let input = NormalizedInput::PointerMove {
                    x_q4,
                    y_q4,
                    modifiers,
                };
                let (kind, payload) = input.encode().unwrap();
                assert_eq!(NormalizedInput::decode(kind, payload), Ok(input));
            }
        }
    }
    let _serial = real_host_core();
    let backend = HostCoreBackend;
    let session = HostSession::open(&backend).unwrap();
    let document = session.create_document().unwrap();
    let window = session.create_window(document).unwrap();
    session.request_redraw(window).unwrap();
    session.invalidate_document(document).unwrap();
    assert_eq!(session.request_redraw(window), Err(SdkError::Stale));
    assert_eq!(
        session.dispatch_redraw(window, |_| panic!("stale window hook invoked")),
        Err(SdkError::Stale)
    );
    session.close_and_destroy().map_err(|(_, e)| e).unwrap();
}

#[derive(Clone, Default)]
struct RecordingInput {
    events: Vec<(u32, u32, String)>,
}

impl narwhal_host_sdk::InputHandler for RecordingInput {
    fn on_input(
        &mut self,
        event: narwhal_host_sdk::InputEvent,
    ) -> narwhal_host_sdk::InputDisposition {
        let text = std::str::from_utf8(&event.text[..event.text_len as usize])
            .unwrap_or("")
            .to_string();
        self.events.push((event.code, event.flags, text));
        if event.code == narwhal_host_sdk::input_abi::KEY_ENTER {
            narwhal_host_sdk::InputDisposition::Handled
        } else {
            narwhal_host_sdk::InputDisposition::Pass
        }
    }
}

#[test]
fn native_input_registration_teardown_reregistration_and_busy_retry() {
    use narwhal_host_sdk::{abi_input_key, input_abi};

    let host = FakeHost::default();
    let session = HostSession::open(&host).unwrap();
    let doc = session.create_document().unwrap();
    let win = session.create_window(doc).unwrap();

    // Register, capture, deliver UTF-8 key, then force BUSY on unregister.
    let reg = session
        .register_input_handler(RecordingInput::default())
        .unwrap();
    reg.capture(win).unwrap();
    let euro = abi_input_key(
        win,
        input_abi::VALUE_PRESS,
        input_abi::KEY_UNMAPPED,
        0,
        "\u{20ac}",
    )
    .unwrap();
    let res = session.dispatch_native_input(euro).unwrap();
    assert_eq!((res.handled, res.delivered), (0, 1));

    host.set_policy(|p| p.force_busy_on_unregister = true);
    let (reg, err) = reg.unregister().err().unwrap();
    assert_eq!(err, SdkError::Busy);

    // Registration stayed alive after BUSY and can still receive events.
    let enter = abi_input_key(win, input_abi::VALUE_PRESS, input_abi::KEY_ENTER, 0, "").unwrap();
    let res2 = session.dispatch_native_input(enter).unwrap();
    assert_eq!((res2.handled, res2.delivered), (1, 1));

    // Clear BUSY: unregister now succeeds and recovers handler without leaks.
    host.set_policy(|p| p.force_busy_on_unregister = false);
    let old_handle = reg.handle();
    let recovered = reg.unregister().map_err(|(_, e)| e).unwrap();
    assert_eq!(
        recovered.events,
        vec![
            (
                input_abi::KEY_UNMAPPED,
                input_abi::FLAG_CAPTURED,
                "\u{20ac}".to_string()
            ),
            (
                input_abi::KEY_ENTER,
                input_abi::FLAG_CAPTURED,
                String::new()
            ),
        ]
    );

    // Re-registration reuses the slot with strictly advancing generation.
    let reg2 = session
        .register_input_handler(RecordingInput::default())
        .unwrap();
    assert_eq!(reg2.handle().slot, old_handle.slot);
    assert!(reg2.handle().generation > old_handle.generation);
    let _ = reg2.unregister().map_err(|(_, e)| e).unwrap();
    session.close_and_destroy().map_err(|(_, e)| e).unwrap();
}
