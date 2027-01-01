//! Contract tests through the exported C ABI. Expectations are written from the
//! measured Python `Point` protocol and the header, not from the engine source.
use narwhal_command_core::*;
use narwhal_pure_core::detmath::DetMath;
use std::mem::size_of;
use std::ptr;

struct Buffers {
    prompt: Vec<u8>,
    message: Vec<u8>,
}

impl Buffers {
    fn new(capacity: usize) -> Self {
        Self {
            prompt: vec![0; capacity],
            message: vec![0; capacity],
        }
    }
    fn record(&mut self) -> ReplyRecord {
        ReplyRecord {
            version: ABI_VERSION,
            size: size_of::<ReplyRecord>() as u32,
            request: u64::MAX,
            document_revision: u64::MAX,
            transition: u32::MAX,
            effect_kind: u32::MAX,
            flags: u32::MAX,
            reserved: u32::MAX,
            effect: u64::MAX,
            effect_revision: u64::MAX,
            point: [f64::NAN; 3],
            prompt: self.prompt.as_mut_ptr(),
            prompt_capacity: self.prompt.len(),
            prompt_len: usize::MAX,
            message: self.message.as_mut_ptr(),
            message_capacity: self.message.len(),
            message_len: usize::MAX,
        }
    }
}

#[derive(Debug)]
struct Seen {
    request: u64,
    revision: u64,
    transition: u32,
    effect_kind: u32,
    effect: u64,
    effect_revision: u64,
    point: [f64; 3],
    flags: u32,
    prompt: String,
    message: String,
}

fn seen(r: &ReplyRecord, b: &Buffers) -> Seen {
    Seen {
        request: r.request,
        revision: r.document_revision,
        transition: r.transition,
        effect_kind: r.effect_kind,
        effect: r.effect,
        effect_revision: r.effect_revision,
        point: r.point,
        flags: r.flags,
        prompt: String::from_utf8(b.prompt[..r.prompt_len].to_vec()).unwrap(),
        message: String::from_utf8(b.message[..r.message_len].to_vec()).unwrap(),
    }
}

fn config(command: u32, revision: u64) -> SessionConfig {
    SessionConfig {
        version: ABI_VERSION,
        size: size_of::<SessionConfig>() as u32,
        command,
        reserved: 0,
        document_revision: revision,
        context: ptr::null(),
    }
}

fn create(revision: u64) -> (SessionHandle, Seen) {
    let mut b = Buffers::new(256);
    let mut r = b.record();
    let result = unsafe { nc_session_create(&config(1, revision), &mut r) };
    assert_eq!(result.status, OK);
    (result.session, seen(&r, &b))
}

fn input(request: u64, revision: u64, kind: u32) -> InputRecord {
    InputRecord {
        version: ABI_VERSION,
        size: size_of::<InputRecord>() as u32,
        request,
        document_revision: revision,
        kind,
        reserved: 0,
        point: [0.0; 3],
        text: ptr::null(),
        text_len: 0,
        context: ptr::null(),
    }
}

fn point(request: u64, revision: u64, p: [f64; 3]) -> InputRecord {
    InputRecord {
        point: p,
        ..input(request, revision, INPUT_POINT)
    }
}

fn text(request: u64, revision: u64, t: &str) -> InputRecord {
    InputRecord {
        text: t.as_ptr(),
        text_len: t.len(),
        ..input(request, revision, INPUT_TEXT)
    }
}

fn feed(s: SessionHandle, i: &InputRecord) -> Result<Seen, i32> {
    let mut b = Buffers::new(512);
    let mut r = b.record();
    match unsafe { nc_session_feed(s, i, &mut r) } {
        OK => Ok(seen(&r, &b)),
        status => Err(status),
    }
}

fn outcome(request: u64, effect: u64, revision: u64, kind: u32, t: &str) -> EffectResult {
    EffectResult {
        version: ABI_VERSION,
        size: size_of::<EffectResult>() as u32,
        request,
        effect,
        document_revision: revision,
        outcome: kind,
        reserved: 0,
        text: if t.is_empty() {
            ptr::null()
        } else {
            t.as_ptr()
        },
        text_len: t.len(),
    }
}

fn resolve(s: SessionHandle, e: &EffectResult) -> Result<Seen, i32> {
    let mut b = Buffers::new(256);
    let mut r = b.record();
    match unsafe { nc_session_resolve(s, e, &mut r) } {
        OK => Ok(seen(&r, &b)),
        status => Err(status),
    }
}

#[test]
fn point_pilot_creates_through_an_acknowledged_effect() {
    let (s, first) = create(5);
    assert_eq!(first.transition, 1);
    assert_eq!(first.prompt, "Location of point object:");
    assert_eq!((first.request, first.revision, first.effect), (0, 5, 0));

    let pending = feed(s, &point(1, 5, [1.5, -2.0, 3.25])).unwrap();
    assert_eq!(
        pending.transition, 2,
        "a point must request an effect, not finish"
    );
    assert_eq!(pending.effect_kind, 1);
    assert_ne!(pending.effect, 0);
    assert_eq!(pending.effect_revision, 5);
    assert_eq!(pending.point, [1.5, -2.0, 3.25]);
    assert_eq!(pending.request, 1);
    assert_eq!(
        pending.message, "",
        "nothing may claim creation before the host acknowledges"
    );

    let done = resolve(
        s,
        &outcome(1, pending.effect, 6, OUTCOME_APPLIED, "Point 01"),
    )
    .unwrap();
    assert_eq!(done.transition, 3);
    assert_eq!(done.message, "Created Point 01");
    assert_eq!(done.revision, 6);
    assert_eq!(done.effect, 0);
    assert_eq!(done.prompt, "");

    assert_eq!(feed(s, &point(2, 6, [0.0; 3])).err(), Some(CLOSED));
    assert_eq!(nc_session_destroy(s), OK);
    assert_eq!(nc_session_destroy(s), STALE);
    assert_eq!(feed(s, &point(3, 6, [0.0; 3])).err(), Some(STALE));
}

#[test]
fn enter_whitespace_and_escape_cancel_without_an_effect() {
    for i in [
        input(1, 0, INPUT_ENTER),
        text(1, 0, "  \t "),
        input(1, 0, INPUT_CANCEL),
    ] {
        let (s, _) = create(0);
        let r = feed(s, &i).unwrap();
        assert_eq!((r.transition, r.effect), (4, 0));
        assert_eq!(r.message, "Point cancelled");
        assert_eq!(feed(s, &input(2, 0, INPUT_ENTER)).err(), Some(CLOSED));
        assert_eq!(nc_session_destroy(s), OK);
    }
}

#[test]
fn typed_coordinates_parse_invalid_text_re_prompts_and_unknown_commands_refuse() {
    // MEASURED Python: a typo re-prompts with the parser's own message; a bare
    // number at a point step is a distance constraint, not a coordinate.
    let (s, _) = create(0);
    let bad = feed(s, &text(1, 0, "abc")).unwrap();
    assert_eq!(bad.transition, 1);
    assert_eq!(bad.message, "'abc' is not a number (unknown name: abc)");
    assert_eq!(bad.prompt, "Location of point object:");
    let bare = feed(s, &text(2, 0, "2")).unwrap();
    assert!(bare
        .message
        .starts_with("a bare number is a distance constraint"));
    let typed = feed(s, &text(3, 0, "1,2,3")).unwrap();
    assert_eq!((typed.transition, typed.point), (2, [1.0, 2.0, 3.0]));
    nc_session_destroy(s);

    let mut b = Buffers::new(64);
    let mut r = b.record();
    let result = unsafe { nc_session_create(&config(999, 0), &mut r) };
    assert_eq!(result.status, UNSUPPORTED);
    assert_eq!(result.session, SessionHandle::default());
}

#[test]
fn malformed_records_and_buffers_are_refused() {
    let mut b = Buffers::new(64);
    let mut r = b.record();
    let bad = |c: SessionConfig, r: &mut ReplyRecord| unsafe { nc_session_create(&c, r).status };
    assert_eq!(
        unsafe { nc_session_create(ptr::null(), &mut r).status },
        MALFORMED
    );
    assert_eq!(
        unsafe { nc_session_create(&config(1, 0), ptr::null_mut()).status },
        MALFORMED
    );
    assert_eq!(
        bad(
            SessionConfig {
                size: 8,
                ..config(1, 0)
            },
            &mut r
        ),
        MALFORMED
    );
    assert_eq!(
        bad(
            SessionConfig {
                version: 2,
                ..config(1, 0)
            },
            &mut r
        ),
        VERSION_MISMATCH
    );
    assert_eq!(
        bad(
            SessionConfig {
                reserved: 1,
                ..config(1, 0)
            },
            &mut r
        ),
        MALFORMED
    );
    let mut wrong = b.record();
    wrong.size -= 8;
    assert_eq!(bad(config(1, 0), &mut wrong), MALFORMED);
    let mut null_with_capacity = b.record();
    null_with_capacity.prompt = ptr::null_mut();
    assert_eq!(bad(config(1, 0), &mut null_with_capacity), MALFORMED);

    let (s, _) = create(0);
    let invalid_utf8 = [0xffu8, 0xfe];
    let long = "x".repeat(4097);
    let cases = [
        InputRecord {
            size: 4,
            ..input(1, 0, INPUT_ENTER)
        },
        InputRecord {
            reserved: 7,
            ..input(1, 0, INPUT_ENTER)
        },
        input(1, 0, 42),
        InputRecord {
            text_len: 3,
            ..input(1, 0, INPUT_TEXT)
        },
        InputRecord {
            text: invalid_utf8.as_ptr(),
            text_len: 2,
            ..input(1, 0, INPUT_TEXT)
        },
        text(1, 0, &long),
        text(1, 0, "a\0b"),
        text(1, 0, "x").clone_with_kind(INPUT_ENTER),
        point(1, 0, [f64::NAN, 0.0, 0.0]),
        point(1, 0, [0.0, f64::INFINITY, 0.0]),
        InputRecord {
            point: [1.0, 0.0, 0.0],
            ..input(1, 0, INPUT_ENTER)
        },
        input(1, 0, 5),
        input(0, 0, INPUT_ENTER),
    ];
    for (n, case) in cases.iter().enumerate() {
        assert_eq!(feed(s, case).err(), Some(MALFORMED), "case {n}");
    }
    assert_eq!(
        feed(
            s,
            &InputRecord {
                version: 9,
                ..input(1, 0, INPUT_ENTER)
            }
        )
        .err(),
        Some(VERSION_MISMATCH)
    );
    assert_eq!(
        unsafe { nc_session_feed(s, ptr::null(), &mut b.record()) },
        MALFORMED
    );
    assert_eq!(
        unsafe { nc_session_feed(s, &input(1, 0, INPUT_ENTER), ptr::null_mut()) },
        MALFORMED
    );
    // None of the refusals consumed request 1 or finished the session.
    assert_eq!(feed(s, &point(1, 0, [0.0; 3])).unwrap().transition, 2);
    nc_session_destroy(s);
}

trait WithKind {
    fn clone_with_kind(self, kind: u32) -> Self;
}
impl WithKind for InputRecord {
    fn clone_with_kind(self, kind: u32) -> Self {
        InputRecord { kind, ..self }
    }
}

#[test]
fn handles_are_generation_checked_and_never_revive() {
    for h in [
        SessionHandle::default(),
        SessionHandle {
            slot: 1,
            generation: 0,
        },
        SessionHandle {
            slot: 65,
            generation: 1,
        },
        SessionHandle {
            slot: u32::MAX,
            generation: u32::MAX,
        },
    ] {
        assert_eq!(feed(h, &input(1, 0, INPUT_ENTER)).err(), Some(STALE));
        assert_eq!(nc_session_destroy(h), STALE);
    }
    let (old, _) = create(0);
    nc_session_destroy(old);
    let (new, _) = create(0);
    assert_ne!(old, new);
    assert_eq!(feed(old, &input(1, 0, INPUT_ENTER)).err(), Some(STALE));
    let forged = SessionHandle {
        slot: new.slot,
        generation: new.generation + 1000,
    };
    assert_eq!(feed(forged, &input(1, 0, INPUT_ENTER)).err(), Some(STALE));
    assert_eq!(feed(new, &input(1, 0, INPUT_ENTER)).unwrap().transition, 4);
    nc_session_destroy(new);
}

#[test]
fn revisions_and_request_order_are_enforced() {
    let (s, _) = create(10);
    assert_eq!(feed(s, &point(1, 9, [0.0; 3])).err(), Some(STALE));
    // A newer host revision is adopted and the effect is bound to it.
    let e = feed(s, &point(1, 12, [0.0; 3])).unwrap();
    assert_eq!((e.revision, e.effect_revision), (12, 12));
    assert_eq!(feed(s, &input(1, 12, INPUT_CANCEL)).err(), Some(DUPLICATE));
    assert_eq!(feed(s, &input(2, 12, INPUT_CANCEL)).err(), Some(BUSY));
    nc_session_destroy(s);

    let (s, _) = create(0);
    assert_eq!(feed(s, &point(5, 0, [f64::NAN; 3])).err(), Some(MALFORMED));
    assert_eq!(feed(s, &input(5, 0, INPUT_CANCEL)).unwrap().request, 5);
    nc_session_destroy(s);

    // OUT_OF_ORDER needs an accepted request that leaves the session open; the
    // pilot's only such input is the effect-producing point, after which only the
    // outcome is admitted, so order is checked before the busy state.
    let (s, _) = create(0);
    feed(s, &point(7, 0, [0.0; 3])).unwrap();
    assert_eq!(
        feed(s, &input(6, 0, INPUT_CANCEL)).err(),
        Some(OUT_OF_ORDER)
    );
    assert_eq!(feed(s, &input(7, 0, INPUT_CANCEL)).err(), Some(DUPLICATE));
    nc_session_destroy(s);
}

#[test]
fn effect_outcomes_are_bound_acknowledged_once_and_never_partial() {
    let (s, _) = create(3);
    let e = feed(s, &point(1, 3, [1.0, 2.0, 3.0])).unwrap();
    let id = e.effect;
    assert_eq!(
        resolve(s, &outcome(1, id + 1, 4, OUTCOME_APPLIED, "P")).err(),
        Some(STALE)
    );
    assert_eq!(
        resolve(s, &outcome(2, id, 4, OUTCOME_APPLIED, "P")).err(),
        Some(STALE)
    );
    assert_eq!(
        resolve(s, &outcome(1, id, 3, OUTCOME_APPLIED, "P")).err(),
        Some(MALFORMED)
    );
    assert_eq!(
        resolve(s, &outcome(1, id, 4, OUTCOME_APPLIED, "")).err(),
        Some(MALFORMED)
    );
    assert_eq!(
        resolve(s, &outcome(1, id, 4, OUTCOME_FAILED, "x")).err(),
        Some(MALFORMED)
    );
    assert_eq!(
        resolve(s, &outcome(1, id, 4, OUTCOME_CANCELLED, "")).err(),
        Some(MALFORMED)
    );
    assert_eq!(
        resolve(s, &outcome(1, id, 3, OUTCOME_CANCELLED, "why")).err(),
        Some(MALFORMED)
    );
    assert_eq!(
        resolve(s, &outcome(1, id, 3, 77, "")).err(),
        Some(MALFORMED)
    );
    let failed = resolve(s, &outcome(1, id, 3, OUTCOME_FAILED, "kernel refused")).unwrap();
    assert_eq!(failed.transition, 5);
    assert_eq!(failed.message, "Error: kernel refused");
    assert_eq!(failed.revision, 3, "a failed effect publishes no revision");
    assert_eq!(
        resolve(s, &outcome(1, id, 3, OUTCOME_FAILED, "again")).err(),
        Some(DUPLICATE)
    );
    assert_eq!(
        resolve(s, &outcome(1, id, 4, OUTCOME_APPLIED, "P")).err(),
        Some(DUPLICATE)
    );
    nc_session_destroy(s);

    let (s, _) = create(0);
    let e = feed(s, &point(1, 0, [0.0; 3])).unwrap();
    let c = resolve(s, &outcome(1, e.effect, 0, OUTCOME_CANCELLED, "")).unwrap();
    assert_eq!((c.transition, c.message.as_str()), (4, "Point cancelled"));
    nc_session_destroy(s);

    let (s, _) = create(0);
    assert_eq!(
        resolve(s, &outcome(1, 1, 1, OUTCOME_APPLIED, "P")).err(),
        Some(STALE)
    );
    assert_eq!(
        resolve(s, &outcome(1, 0, 1, OUTCOME_APPLIED, "P")).err(),
        Some(STALE)
    );
    nc_session_destroy(s);
}

fn claim_record(request: u64, effect: u64, revision: u64) -> ClaimRecord {
    ClaimRecord {
        version: ABI_VERSION,
        size: size_of::<ClaimRecord>() as u32,
        request,
        effect,
        document_revision: revision,
        effect_kind: u32::MAX,
        reserved: 0,
        effect_revision: u64::MAX,
        point: [f64::NAN; 3],
    }
}

fn claim(s: SessionHandle, request: u64, effect: u64, revision: u64) -> Result<ClaimRecord, i32> {
    let mut c = claim_record(request, effect, revision);
    match unsafe { nc_session_claim(s, &mut c) } {
        OK => Ok(c),
        status => {
            // A refusal writes nothing back.
            assert_eq!(
                (c.effect_kind, c.effect_revision),
                (u32::MAX, u64::MAX),
                "refused claim wrote outputs"
            );
            Err(status)
        }
    }
}

#[test]
fn a_native_executor_claims_an_effect_exactly_once_before_publishing() {
    let (s, _) = create(7);
    // Nothing pending yet: unknown effect.
    assert_eq!(claim(s, 1, 1, 7).err(), Some(STALE));
    let pending = feed(s, &point(1, 7, [4.0, -5.5, 6.25])).unwrap();
    let e = pending.effect;

    // Wrong ids and a moved document are refused without consuming the claim.
    assert_eq!(claim(s, 2, e, 7).err(), Some(STALE), "request mismatch");
    assert_eq!(claim(s, 1, e + 1, 7).err(), Some(STALE), "unknown effect");
    assert_eq!(
        claim(s, 1, e, 8).err(),
        Some(STALE),
        "document moved since the effect"
    );
    assert_eq!(
        claim(s, 1, e, 6).err(),
        Some(STALE),
        "document behind the effect"
    );

    // The claim returns the SESSION's effect, not caller-supplied values.
    let c = claim(s, 1, e, 7).unwrap();
    assert_eq!(c.effect_kind, 1, "NC_EFFECT_CREATE_POINT");
    assert_eq!(c.effect_revision, 7);
    assert_eq!(c.point, [4.0, -5.5, 6.25]);
    assert_eq!((c.request, c.effect, c.document_revision), (1, e, 7));

    // A second claim (a duplicate delivery) is refused before any publication.
    assert_eq!(claim(s, 1, e, 7).err(), Some(DUPLICATE));
    // The claimed effect still blocks input, Cancel included.
    assert_eq!(feed(s, &input(2, 7, INPUT_CANCEL)).err(), Some(BUSY));

    // The claimant reports the outcome as usual; afterwards the effect is gone.
    let done = resolve(s, &outcome(1, e, 8, OUTCOME_APPLIED, "Point1")).unwrap();
    assert_eq!(done.message, "Created Point1");
    assert_eq!(claim(s, 1, e, 8).err(), Some(DUPLICATE), "resolved effect");
    assert_eq!(nc_session_destroy(s), OK);
    assert_eq!(claim(s, 1, e, 8).err(), Some(STALE), "destroyed session");
}

#[test]
fn claims_reset_per_effect_and_refuse_malformed_records() {
    let (s, _) = create(1);
    let e = feed(s, &point(1, 1, [1.0, 2.0, 3.0])).unwrap().effect;
    // A failed claim-holder resolves FAILED at the base revision; the session ends.
    claim(s, 1, e, 1).unwrap();
    let failed = resolve(s, &outcome(1, e, 1, OUTCOME_FAILED, "kernel refused")).unwrap();
    assert_eq!(failed.message, "Error: kernel refused");
    assert_eq!(nc_session_destroy(s), OK);

    // A later session's effect is claimable even after an earlier one was claimed.
    let (t, _) = create(3);
    let e = feed(t, &point(1, 3, [0.0, 0.0, 1.0])).unwrap().effect;
    let mut bad = claim_record(1, e, 3);
    bad.reserved = 1;
    assert_eq!(unsafe { nc_session_claim(t, &mut bad) }, MALFORMED);
    let mut bad = claim_record(1, e, 3);
    bad.size -= 8;
    assert_eq!(unsafe { nc_session_claim(t, &mut bad) }, MALFORMED);
    let mut bad = claim_record(1, e, 3);
    bad.version += 1;
    assert_eq!(unsafe { nc_session_claim(t, &mut bad) }, VERSION_MISMATCH);
    assert_eq!(unsafe { nc_session_claim(t, ptr::null_mut()) }, MALFORMED);
    // None of those consumed it.
    assert_eq!(claim(t, 1, e, 3).unwrap().point, [0.0, 0.0, 1.0]);
    // Cancelling via the outcome after a claim is coherent too.
    resolve(t, &outcome(1, e, 3, OUTCOME_CANCELLED, "")).unwrap();
    assert_eq!(nc_session_destroy(t), OK);
}

#[test]
fn capacity_failures_report_sizes_and_allow_an_exact_retry() {
    let mut empty = ReplyRecord {
        prompt: ptr::null_mut(),
        prompt_capacity: 0,
        message: ptr::null_mut(),
        message_capacity: 0,
        ..Buffers::new(0).record()
    };
    let r = unsafe { nc_session_create(&config(1, 0), &mut empty) };
    assert_eq!(r.status, CAPACITY);
    assert_eq!(empty.prompt_len, "Location of point object:".len());
    assert_eq!(empty.message_len, 0);
    assert_eq!(
        empty.transition,
        u32::MAX,
        "nothing but lengths may be written"
    );

    let (s, _) = create(0);
    let e = feed(s, &point(1, 0, [0.0; 3])).unwrap();
    let ack = outcome(1, e.effect, 1, OUTCOME_APPLIED, "Point 7");
    let mut small = Buffers::new(4);
    let mut rec = small.record();
    assert_eq!(unsafe { nc_session_resolve(s, &ack, &mut rec) }, CAPACITY);
    assert_eq!(rec.message_len, "Created Point 7".len());
    assert_eq!(small.message, vec![0; 4], "no partial copy");
    // Exactly the same acknowledgement succeeds once the buffer is large enough.
    let done = resolve(s, &ack).unwrap();
    assert_eq!(done.message, "Created Point 7");
    nc_session_destroy(s);
}

#[test]
fn destroying_a_pending_session_abandons_its_effect() {
    let (s, _) = create(0);
    let e = feed(s, &point(1, 0, [0.0; 3])).unwrap();
    assert_eq!(nc_session_destroy(s), OK);
    assert_eq!(
        resolve(s, &outcome(1, e.effect, 1, OUTCOME_APPLIED, "P")).err(),
        Some(STALE)
    );
}

#[test]
fn independent_sessions_progress_concurrently() {
    let threads: Vec<_> = (0..8)
        .map(|t| {
            std::thread::spawn(move || {
                for n in 0..200u64 {
                    let (s, _) = create(n);
                    let x = t as f64 * 1000.0 + n as f64;
                    let e = feed(s, &point(1, n, [x, 0.0, 0.0])).unwrap();
                    assert_eq!(e.point[0], x);
                    let label = format!("T{t}-{n}");
                    let d =
                        resolve(s, &outcome(1, e.effect, n + 1, OUTCOME_APPLIED, &label)).unwrap();
                    assert_eq!(d.message, format!("Created {label}"));
                    assert_eq!(nc_session_destroy(s), OK);
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
}

fn front(unit: &str, selection: &[TextRef]) -> ContextRecord {
    ContextRecord {
        version: ABI_VERSION,
        size: size_of::<ContextRecord>() as u32,
        origin: [0.0, 4.0, 0.0],
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 0.0, 1.0],
        zaxis: [0.0, -1.0, 0.0],
        model_unit: unit.as_ptr(),
        model_unit_len: unit.len(),
        selection: if selection.is_empty() {
            ptr::null()
        } else {
            selection.as_ptr()
        },
        selection_len: selection.len(),
    }
}

#[test]
fn host_context_is_copied_validated_and_applied() {
    let names = ["Box 01"];
    let refs: Vec<TextRef> = names
        .iter()
        .map(|n| TextRef {
            text: n.as_ptr(),
            len: n.len(),
        })
        .collect();
    let good = front("Meters", &refs);
    let (s, _) = create(0);
    let with = |c: &ContextRecord, request: u64, t: &str| InputRecord {
        context: c,
        ..text(request, 0, t)
    };
    let bad_cases = [
        ContextRecord { version: 3, ..good },
        ContextRecord { size: 8, ..good },
        ContextRecord {
            origin: [f64::NAN, 0.0, 0.0],
            ..good
        },
        ContextRecord {
            zaxis: [0.0, f64::INFINITY, 0.0],
            ..good
        },
        ContextRecord {
            model_unit_len: 0,
            ..good
        },
        ContextRecord {
            selection: ptr::null(),
            ..good
        },
    ];
    let expected = [
        VERSION_MISMATCH,
        MALFORMED,
        MALFORMED,
        MALFORMED,
        MALFORMED,
        MALFORMED,
    ];
    for (case, status) in bad_cases.iter().zip(expected) {
        assert_eq!(feed(s, &with(case, 1, "1,2")).err(), Some(status));
    }
    let empty_name = [TextRef {
        text: ptr::null(),
        len: 0,
    }];
    assert_eq!(
        feed(s, &with(&front("Meters", &empty_name), 1, "1,2")).err(),
        Some(MALFORMED)
    );
    // MEASURED cplane.to_world: Front reads (u, v) as (u, 0, v) from the origin.
    let e = feed(s, &with(&good, 1, "1,2")).unwrap();
    assert_eq!((e.transition, e.point), (2, [1.0, 4.0, 2.0]));
    nc_session_destroy(s);
    // The model unit converts typed lengths: 3mm in a Meters document.
    let (s, _) = create(0);
    let e = feed(s, &with(&good, 1, "3mm,0")).unwrap();
    assert_eq!(e.point, [0.003, 4.0, 0.0]);
    nc_session_destroy(s);
}

// ---------------------------------------------------------------- Delete (#234)
// MEASURED from commands.py DeleteCmd: one OBJECTS_MULTI step "Select objects to
// delete:", preselect_names = 1 (a preselection runs at once), cancel_on_empty_set.

fn refs(names: &[&str]) -> Vec<TextRef> {
    names
        .iter()
        .map(|n| TextRef {
            text: n.as_ptr(),
            len: n.len(),
        })
        .collect()
}

fn create_delete(revision: u64, context: *const ContextRecord) -> (SessionHandle, Seen) {
    let mut b = Buffers::new(256);
    let mut r = b.record();
    let cfg = SessionConfig {
        context,
        ..config(2, revision)
    };
    let result = unsafe { nc_session_create(&cfg, &mut r) };
    assert_eq!(result.status, OK);
    (result.session, seen(&r, &b))
}

fn names_record(request: u64, effect: u64, buffer: &mut [u8]) -> NamesRecord {
    NamesRecord {
        version: ABI_VERSION,
        size: size_of::<NamesRecord>() as u32,
        request,
        effect,
        count: u32::MAX,
        reserved: 0,
        names: if buffer.is_empty() {
            ptr::null_mut()
        } else {
            buffer.as_mut_ptr()
        },
        names_capacity: buffer.len(),
        names_len: usize::MAX,
    }
}

fn effect_names(s: SessionHandle, request: u64, effect: u64) -> Result<Vec<String>, i32> {
    let mut buffer = vec![0u8; 256];
    let mut record = names_record(request, effect, &mut buffer);
    match unsafe { nc_session_effect_names(s, &mut record) } {
        OK => {
            let text = String::from_utf8(buffer[..record.names_len].to_vec()).unwrap();
            let names: Vec<String> = if record.count == 0 {
                Vec::new()
            } else {
                text.split('\0').map(str::to_owned).collect()
            };
            assert_eq!(names.len(), record.count as usize);
            Ok(names)
        }
        status => Err(status),
    }
}

#[test]
fn delete_preselection_becomes_one_named_effect_resolved_by_count() {
    let selected = ["Box 01", "Curve 7"];
    let r = refs(&selected);
    let ctx = front("Millimeters", &r);
    let (s, first) = create_delete(4, &ctx);
    // A preselection fills the step and runs immediately: the first reply is the effect.
    assert_eq!((first.transition, first.effect_kind), (2, 2));
    assert_eq!(
        (first.effect, first.effect_revision, first.point),
        (1, 4, [0.0; 3])
    );
    assert_eq!(first.message, "");
    assert_eq!(effect_names(s, 0, 1).unwrap(), ["Box 01", "Curve 7"]);
    // Reading names is not a claim and changes nothing: it can repeat.
    assert_eq!(effect_names(s, 0, 1).unwrap(), ["Box 01", "Curve 7"]);
    assert_eq!(effect_names(s, 0, 2), Err(STALE));
    assert_eq!(effect_names(s, 1, 1), Err(STALE));
    let claimed = claim(s, 0, 1, 4).unwrap();
    assert_eq!((claimed.effect_kind, claimed.point), (2, [0.0; 3]));
    assert_eq!(
        effect_names(s, 0, 1).unwrap().len(),
        2,
        "names stay readable once claimed"
    );

    // The count is canonical decimal, bounded by the names, and the revision
    // advances exactly when something was removed.
    for (revision, t) in [
        (5, ""),
        (5, "x"),
        (5, "02"),
        (5, "+2"),
        (5, " 2"),
        (5, "3"),
        (4, "2"),
        (5, "0"),
        (5, "18446744073709551616"),
    ] {
        assert_eq!(
            resolve(s, &outcome(0, 1, revision, OUTCOME_APPLIED, t)).unwrap_err(),
            MALFORMED,
            "{t:?} at {revision}"
        );
    }
    let done = resolve(s, &outcome(0, 1, 5, OUTCOME_APPLIED, "2")).unwrap();
    assert_eq!((done.transition, done.revision), (3, 5));
    assert_eq!(done.message, "Deleted 2 object(s)");
    assert_eq!(effect_names(s, 0, 1), Err(DUPLICATE));
    assert_eq!(nc_session_destroy(s), OK);
    assert_eq!(effect_names(s, 0, 1), Err(STALE));
}

#[test]
fn delete_prompts_collects_typed_names_and_cancels_when_empty() {
    let (s, first) = create_delete(0, ptr::null());
    assert_eq!(
        (first.transition, first.prompt.as_str()),
        (1, "Select objects to delete:")
    );
    // Empty confirm with nothing selected cancels (cancel_on_empty_set).
    let cancelled = feed(s, &input(1, 0, INPUT_ENTER)).unwrap();
    assert_eq!(
        (cancelled.transition, cancelled.message.as_str()),
        (4, "Delete cancelled")
    );
    nc_session_destroy(s);

    let (s, _) = create_delete(0, ptr::null());
    let added = feed(s, &text(1, 0, "Box 01")).unwrap();
    assert_eq!(added.transition, 1);
    assert_eq!(
        added.message,
        "Box 01 added (1 so far) -- press Enter when done"
    );
    let effect = feed(s, &input(2, 0, INPUT_ENTER)).unwrap();
    assert_eq!(
        (effect.transition, effect.effect_kind, effect.effect),
        (2, 2, 1)
    );
    assert_eq!(effect_names(s, 2, 1).unwrap(), ["Box 01"]);
    // Nothing removed (the name no longer exists): applied at the BASE revision.
    let none = resolve(s, &outcome(2, 1, 0, OUTCOME_APPLIED, "0")).unwrap();
    assert_eq!(
        (none.transition, none.message.as_str()),
        (3, "Deleted 0 object(s)")
    );
    nc_session_destroy(s);

    // FAILED keeps the base revision and reports the reason, as for Point.
    let (s, _) = create_delete(3, ptr::null());
    feed(s, &text(1, 3, "A")).unwrap();
    feed(s, &input(2, 3, INPUT_ENTER)).unwrap();
    let failed = resolve(s, &outcome(2, 1, 3, OUTCOME_FAILED, "locked")).unwrap();
    assert_eq!(
        (failed.transition, failed.message.as_str()),
        (5, "Error: locked")
    );
    nc_session_destroy(s);
}

#[test]
fn effect_names_report_capacity_and_refuse_malformed_records() {
    let selected = ["Alpha", "Beta"];
    let r = refs(&selected);
    let ctx = front("Millimeters", &r);
    let (s, _) = create_delete(0, &ctx);
    // Too small: count and required length only, nothing copied; exact retry works.
    let mut small = vec![0xAAu8; 4];
    let mut record = names_record(0, 1, &mut small);
    assert_eq!(unsafe { nc_session_effect_names(s, &mut record) }, CAPACITY);
    assert_eq!((record.count, record.names_len), (2, "Alpha\0Beta".len()));
    assert_eq!(small, [0xAA; 4]);
    let mut exact = vec![0u8; record.names_len];
    let mut record = names_record(0, 1, &mut exact);
    assert_eq!(unsafe { nc_session_effect_names(s, &mut record) }, OK);
    assert_eq!(exact, b"Alpha\0Beta");
    // Malformed records change nothing and write nothing.
    let mut buffer = vec![0u8; 64];
    for mutate in [
        |r: &mut NamesRecord| r.version = 2,
        |r: &mut NamesRecord| r.size = 8,
        |r: &mut NamesRecord| r.reserved = 1,
        |r: &mut NamesRecord| r.names = ptr::null_mut(),
    ] {
        let mut record = names_record(0, 1, &mut buffer);
        mutate(&mut record);
        let status = unsafe { nc_session_effect_names(s, &mut record) };
        assert!(
            status == MALFORMED || status == VERSION_MISMATCH,
            "{status}"
        );
        assert_eq!((record.count, record.names_len), (u32::MAX, usize::MAX));
    }
    assert_eq!(
        unsafe { nc_session_effect_names(s, ptr::null_mut()) },
        MALFORMED
    );
    // A Point effect carries no names.
    nc_session_destroy(s);
    let (p, _) = create(0);
    feed(p, &point(1, 0, [1.0, 2.0, 3.0])).unwrap();
    assert_eq!(effect_names(p, 1, 1).unwrap(), Vec::<String>::new());
    nc_session_destroy(p);
}

// ---------------------------------------------------------------- Hide/Lock/Show/Unlock (#234)
// MEASURED from commands.py HideCmd/LockCmd/ShowCmd/UnlockCmd and Research13
// #160/#161/#181 (the counted Show/Unlock wording).

fn create_command(
    command: u32,
    revision: u64,
    context: *const ContextRecord,
) -> (SessionHandle, Seen) {
    let mut b = Buffers::new(256);
    let mut r = b.record();
    let cfg = SessionConfig {
        context,
        ..config(command, revision)
    };
    let result = unsafe { nc_session_create(&cfg, &mut r) };
    assert_eq!(result.status, OK);
    (result.session, seen(&r, &b))
}

#[test]
fn hide_and_lock_take_the_selection_silently_and_resolve_by_count() {
    for (command, kind, prompt) in [
        (3, 3, "Select objects to hide:"),
        (4, 4, "Select objects to lock:"),
    ] {
        let selected = ["A", "B"];
        let r = refs(&selected);
        let ctx = front("Millimeters", &r);
        let (s, first) = create_command(command, 2, &ctx);
        assert_eq!(
            (first.transition, first.effect_kind, first.effect_revision),
            (2, kind, 2)
        );
        assert_eq!(effect_names(s, 0, 1).unwrap(), ["A", "B"]);
        assert_eq!(claim(s, 0, 1, 2).unwrap().effect_kind, kind);
        // Bounded by the names; the revision may stay (published by the next capture).
        for (revision, t) in [(2, "3"), (1, "1"), (2, "01"), (2, "")] {
            assert_eq!(
                resolve(s, &outcome(0, 1, revision, OUTCOME_APPLIED, t)).unwrap_err(),
                MALFORMED,
                "{t:?} at {revision}"
            );
        }
        let done = resolve(s, &outcome(0, 1, 2, OUTCOME_APPLIED, "2")).unwrap();
        assert_eq!((done.transition, done.message.as_str()), (3, ""), "silent");
        nc_session_destroy(s);

        // Without a selection: the prompt, and an empty confirm cancels SILENTLY.
        let (s, first) = create_command(command, 0, ptr::null());
        assert_eq!((first.transition, first.prompt.as_str()), (1, prompt));
        let cancelled = feed(s, &input(1, 0, INPUT_ENTER)).unwrap();
        assert_eq!((cancelled.transition, cancelled.message.as_str()), (4, ""));
        nc_session_destroy(s);
    }
}

#[test]
fn show_and_unlock_run_at_once_and_report_counts() {
    for (command, kind, none, one, many) in [
        (
            5,
            5,
            "No objects are hidden.",
            "Showing one hidden object.",
            "Showing 3 hidden objects.",
        ),
        (
            6,
            6,
            "No objects are locked.",
            "Unlocking one object.",
            "Unlocking 3 objects.",
        ),
    ] {
        for (count, message) in [("0", none), ("1", one), ("3", many)] {
            let (s, first) = create_command(command, 7, ptr::null());
            assert_eq!((first.transition, first.effect_kind), (2, kind));
            assert_eq!(effect_names(s, 0, 1).unwrap(), Vec::<String>::new());
            let done = resolve(s, &outcome(0, 1, 8, OUTCOME_APPLIED, count)).unwrap();
            assert_eq!((done.transition, done.message.as_str()), (3, message));
            nc_session_destroy(s);
        }
        let (s, _) = create_command(command, 7, ptr::null());
        assert_eq!(
            resolve(s, &outcome(0, 1, 6, OUTCOME_APPLIED, "1")).unwrap_err(),
            MALFORMED,
            "the revision never goes back"
        );
        nc_session_destroy(s);
    }
}

// ---------------------------------------------------------------- Move (#234 transform slice)
// MEASURED from commands.py MoveCmd / _FromToTransformCmd: steps, Vertical (`on_mode`,
// `_parse_distance`, `_delta_of`) and "Moved <n> object(s)".

fn top(selection: &[TextRef]) -> ContextRecord {
    ContextRecord {
        origin: [0.0; 3],
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 1.0, 0.0],
        zaxis: [0.0, 0.0, 1.0],
        ..front("Millimeters", selection)
    }
}

fn with_context(record: InputRecord, context: &ContextRecord) -> InputRecord {
    InputRecord { context, ..record }
}

#[test]
fn move_translates_the_selection_by_to_minus_from() {
    let selected = ["Curve 1", "Point 2"];
    let r = refs(&selected);
    let ctx = top(&r);
    let (s, first) = create_command(7, 3, &ctx);
    assert_eq!(
        (first.transition, first.prompt.as_str()),
        (
            1,
            "Point to move from. Press Enter to use bounding box center ( Normal  Vertical ):"
        )
    );
    let from = feed(s, &with_context(text(1, 3, "1,2,3"), &ctx)).unwrap();
    assert_eq!(
        (from.transition, from.prompt.as_str()),
        (1, "Point to move to:")
    );
    // Relative to the last point, exactly as a typed point at any point step.
    let effect = feed(s, &with_context(text(2, 3, "r10,0,-1"), &ctx)).unwrap();
    assert_eq!((effect.transition, effect.effect_kind), (2, 7));
    assert_eq!(
        (effect.point, effect.effect_revision),
        ([10.0, 0.0, -1.0], 3)
    );
    assert_eq!(effect_names(s, 2, 1).unwrap(), ["Curve 1", "Point 2"]);
    let claimed = claim(s, 2, 1, 3).unwrap();
    assert_eq!((claimed.effect_kind, claimed.point), (7, [10.0, 0.0, -1.0]));
    assert_eq!(
        resolve(s, &outcome(2, 1, 3, OUTCOME_APPLIED, "3")).unwrap_err(),
        MALFORMED,
        "no more objects than names"
    );
    let done = resolve(s, &outcome(2, 1, 3, OUTCOME_APPLIED, "2")).unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Moved 2 object(s)")
    );
    nc_session_destroy(s);
}

#[test]
fn move_vertical_uses_the_cplane_normal_and_other_modes_refuse() {
    let selected = ["A"];
    let r = refs(&selected);
    let ctx = top(&r);
    // A typed distance under Vertical: along the CPlane normal.
    let (s, _) = create_command(7, 0, &ctx);
    let v = feed(s, &with_context(text(1, 0, "v"), &ctx)).unwrap();
    assert_eq!(
        v.message,
        "Move: Vertical -- the move is along the CPlane normal"
    );
    feed(s, &with_context(text(2, 0, "5,5,5"), &ctx)).unwrap();
    let e = feed(s, &with_context(text(3, 0, "-2.5"), &ctx)).unwrap();
    assert_eq!((e.transition, e.point), (2, [0.0, 0.0, -2.5]));
    nc_session_destroy(s);
    // A picked point under Vertical keeps only its normal component (Front CPlane: -Y).
    let fr = front("Millimeters", &r);
    let (s, _) = create_command(7, 0, &fr);
    feed(s, &with_context(text(1, 0, "Vertical"), &fr)).unwrap();
    let mut pick = point(2, 0, [1.0, 1.0, 1.0]);
    pick.context = &fr;
    feed(s, &pick).unwrap();
    let mut to = point(3, 0, [9.0, -3.0, 7.0]);
    to.context = &fr;
    let e = feed(s, &to).unwrap();
    assert_eq!((e.transition, e.point), (2, [0.0, -4.0, 0.0]));
    nc_session_destroy(s);
    // Declared-only SubCrv refuses with MoveCmd.subcrv_refusal and changes nothing.
    let (s, _) = create_command(7, 0, &ctx);
    let refused = feed(s, &with_context(text(1, 0, "SubCrv"), &ctx)).unwrap();
    assert_eq!(
        refused.message,
        "Move: SubCrv is not implemented yet (Move transforms document objects rather than an ephemeral sub-curve)"
    );
    feed(s, &with_context(text(2, 0, "0,0,0"), &ctx)).unwrap();
    let e = feed(s, &with_context(text(3, 0, "-2.5"), &ctx)).unwrap();
    assert_eq!(
        e.transition, 1,
        "without Vertical a bare number is not a point"
    );
    nc_session_destroy(s);
}

#[test]
fn move_normal_handles_refusals_and_surface_normal_displacement() {
    // Before objects are selected, Normal refuses cleanly and stays at step 0.
    let (s, _) = create_command(7, 0, ptr::null());
    let early = feed(s, &text(1, 0, "Normal")).unwrap();
    assert_eq!(
        (early.transition, early.message.as_str()),
        (1, "Move: select the objects before Normal")
    );
    nc_session_destroy(s);

    let selected = ["A"];
    let r = refs(&selected);
    let ctx = top(&r);
    // Vertical + Normal refused, and Normal after FROM point refused.
    let (s, _) = create_command(7, 0, &ctx);
    feed(s, &with_context(text(1, 0, "Vertical"), &ctx)).unwrap();
    let comb = feed(s, &with_context(text(2, 0, "Normal"), &ctx)).unwrap();
    assert_eq!(
        (comb.transition, comb.message.as_str()),
        (1, "Move: Normal cannot be combined with Vertical")
    );
    nc_session_destroy(s);

    let (s, _) = create_command(7, 0, &ctx);
    feed(s, &with_context(text(1, 0, "0,0,0"), &ctx)).unwrap();
    let late = feed(s, &with_context(text(2, 0, "Normal"), &ctx)).unwrap();
    assert_eq!(
        (late.transition, late.message.as_str()),
        (1, "Move: Normal is chosen before the point to move from")
    );
    nc_session_destroy(s);

    // Full Move Normal flow: signed distance along a tilted surface normal (3,4,0)/5.
    let (s, _) = create_command(7, 5, &ctx);
    let mode = feed(s, &with_context(text(1, 5, "Normal"), &ctx)).unwrap();
    assert_eq!(
        (mode.transition, mode.message.as_str(), mode.prompt.as_str()),
        (
            1,
            "Move: Normal -- select a surface and point to define the normal direction",
            "Select surface for normal direction ( Vertical  Normal  SubCrv ):"
        )
    );
    // Vertical cannot be combined with Normal.
    let comb2 = feed(s, &with_context(text(2, 5, "Vertical"), &ctx)).unwrap();
    assert_eq!(
        (comb2.transition, comb2.message.as_str()),
        (1, "Move: Vertical cannot be combined with Normal")
    );
    let srf = feed(s, &with_context(text(3, 5, "Wall"), &ctx)).unwrap();
    assert_eq!(
        (srf.transition, srf.prompt.as_str()),
        (
            1,
            "Point on surface for normal direction ( Vertical  Normal  SubCrv ):"
        )
    );
    let mut normal_ctx = top(&r);
    normal_ctx.zaxis = [0.6, 0.8, 0.0];
    let pt = feed(s, &with_context(point(4, 5, [1.0, 2.0, 3.0]), &normal_ctx)).unwrap();
    assert_eq!(
        (pt.transition, pt.prompt.as_str()),
        (1, "Point to move to ( Vertical  Normal  SubCrv ):")
    );
    // Step 3 uses the real viewport CPlane (`ctx`), while displacement uses the captured surface normal.
    let e = feed(s, &with_context(text(5, 5, "10"), &ctx)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 7));
    assert_eq!(e.point, [6.0, 8.0, 0.0]);
    assert_eq!(effect_names(s, 5, e.effect).unwrap(), ["A"]);
    nc_session_destroy(s);

    // Move Normal with a destination point projects (to - origin) onto the surface normal.
    let (s, _) = create_command(7, 5, &ctx);
    feed(s, &with_context(text(1, 5, "Normal"), &ctx)).unwrap();
    feed(s, &with_context(text(2, 5, "Wall"), &ctx)).unwrap();
    feed(s, &with_context(point(3, 5, [1.0, 2.0, 3.0]), &normal_ctx)).unwrap();
    // target = (11, 2, 3) -> diff = (10, 0, 0) -> dot with (0.6, 0.8, 0) = 6 -> (3.6, 4.8, 0)
    let e = feed(s, &with_context(text(4, 5, "11,2,3"), &ctx)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 7));
    assert!((e.point[0] - 3.6).abs() < 1e-12);
    assert!((e.point[1] - 4.8).abs() < 1e-12);
    assert_eq!(e.point[2], 0.0);
    nc_session_destroy(s);
}

#[test]
fn move_without_a_selection_prompts_and_an_empty_confirm_cancels() {
    let (s, first) = create_command(7, 0, ptr::null());
    assert!(
        first.prompt.starts_with("Select objects to move"),
        "{}",
        first.prompt
    );
    let cancelled = feed(s, &input(1, 0, INPUT_ENTER)).unwrap();
    assert_eq!(
        (cancelled.transition, cancelled.message.as_str()),
        (4, "Move cancelled")
    );
    nc_session_destroy(s);
}

#[test]
fn move_vertical_follows_the_cplane_of_the_latest_input() {
    // Python's transforms re-read `_plane` on every feed: a CPlane change mid-command
    // changes the Vertical normal.
    let selected = ["A"];
    let r = refs(&selected);
    let (t, f) = (top(&r), front("Millimeters", &r));
    let (s, _) = create_command(7, 0, &t);
    feed(s, &with_context(text(1, 0, "Vertical"), &t)).unwrap();
    feed(s, &with_context(text(2, 0, "0,0,0"), &t)).unwrap();
    let e = feed(s, &with_context(text(3, 0, "2"), &f)).unwrap();
    assert_eq!((e.transition, e.point), (2, [0.0, -2.0, 0.0]));
    nc_session_destroy(s);
}

// ------------------------------------------------------------------ Line (#219)
// Every prompt and message below was MEASURED by driving the real Python `LineCmd`
// (`begin`/`_feed`) in the Blender host on 2026-12-03.
const LINE_START: &str = "Start of line ( BothSides=No  Normal  Angled  Vertical  FourPoint  Bisector  Perpendicular  Tangent  Extension ):";
const LINE_END: &str = "End of line ( BothSides=No  Normal  Angled  Vertical  FourPoint  Bisector  Perpendicular  Tangent  Extension ):";
const LINE_MIDDLE: &str = "Middle of line ( BothSides=Yes  Normal  Angled  Vertical  FourPoint  Bisector  Perpendicular  Tangent  Extension ):";
const LINE_END_BOTH: &str = "End of line ( BothSides=Yes  Normal  Angled  Vertical  FourPoint  Bisector  Perpendicular  Tangent  Extension ):";

fn points_record(request: u64, effect: u64, buffer: &mut [[f64; 3]]) -> PointsRecord {
    PointsRecord {
        version: ABI_VERSION,
        size: size_of::<PointsRecord>() as u32,
        request,
        effect,
        count: u32::MAX,
        reserved: 0,
        points: if buffer.is_empty() {
            ptr::null_mut()
        } else {
            buffer.as_mut_ptr()
        },
        points_capacity: buffer.len(),
    }
}

fn effect_points(s: SessionHandle, request: u64, effect: u64) -> Result<Vec<[f64; 3]>, i32> {
    let mut buffer = vec![[f64::NAN; 3]; 8];
    let mut record = points_record(request, effect, &mut buffer);
    match unsafe { nc_session_effect_points(s, &mut record) } {
        OK => Ok(buffer[..record.count as usize].to_vec()),
        status => Err(status),
    }
}

fn line(revision: u64) -> SessionHandle {
    let (s, first) = create_command(8, revision, ptr::null());
    assert_eq!((first.transition, first.prompt.as_str()), (1, LINE_START));
    s
}

#[test]
fn line_creates_one_exact_line_through_an_acknowledged_effect() {
    let s = line(3);
    let start = feed(s, &text(1, 3, "0,0,0")).unwrap();
    assert_eq!(
        (
            start.transition,
            start.prompt.as_str(),
            start.message.as_str()
        ),
        (1, LINE_END, "")
    );
    let pending = feed(s, &text(2, 3, "3,4,0")).unwrap();
    assert_eq!(
        (pending.transition, pending.effect_kind),
        (2, 8),
        "NC_EFFECT_CREATE_LINE"
    );
    assert_eq!((pending.effect_revision, pending.point), (3, [0.0; 3]));
    assert_eq!(
        pending.message, "",
        "nothing may claim creation before the host acknowledges"
    );
    assert_eq!(
        effect_points(s, 2, pending.effect).unwrap(),
        [[0.0, 0.0, 0.0], [3.0, 4.0, 0.0]]
    );
    let c = claim(s, 2, pending.effect, 3).unwrap();
    assert_eq!(
        (c.effect_kind, c.effect_revision, c.point),
        (8, 3, [0.0; 3])
    );
    // Points stay readable while claimed; the session's own copy, never the caller's.
    assert_eq!(
        effect_points(s, 2, pending.effect).unwrap()[1],
        [3.0, 4.0, 0.0]
    );
    assert_eq!(
        resolve(s, &outcome(2, pending.effect, 3, OUTCOME_APPLIED, "Line1")).unwrap_err(),
        MALFORMED,
        "a created line must advance the revision"
    );
    assert_eq!(
        resolve(s, &outcome(2, pending.effect, 4, OUTCOME_APPLIED, "")).unwrap_err(),
        MALFORMED,
        "a created line needs its display name"
    );
    let done = resolve(s, &outcome(2, pending.effect, 4, OUTCOME_APPLIED, "Line1")).unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Line1")
    );
    assert_eq!(effect_points(s, 2, pending.effect).err(), Some(DUPLICATE));
    assert_eq!(feed(s, &text(3, 4, "1,1,1")).err(), Some(CLOSED));
    nc_session_destroy(s);
}

#[test]
fn line_takes_picks_relative_and_cplane_coordinates() {
    // Two viewport picks (host-resolved WORLD points).
    let s = line(0);
    feed(s, &point(1, 0, [1.5, -2.0, 0.25])).unwrap();
    let e = feed(s, &point(2, 0, [4.0, 8.0, -1.0])).unwrap();
    assert_eq!(
        effect_points(s, 2, e.effect).unwrap(),
        [[1.5, -2.0, 0.25], [4.0, 8.0, -1.0]]
    );
    nc_session_destroy(s);
    // A relative end from the start (MEASURED: "r1,1,0" from 0,0,0 ends at 1,1,0).
    let s = line(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let e = feed(s, &text(2, 0, "r1,1,0")).unwrap();
    assert_eq!(effect_points(s, 2, e.effect).unwrap()[1], [1.0, 1.0, 0.0]);
    nc_session_destroy(s);
    // Typed points are read in the active CPlane (Front, origin y = 4): (u, v) -> (u, 4, v).
    let ctx = front("Millimeters", &[]);
    let s = line(0);
    feed(s, &with_context(text(1, 0, "3,5"), &ctx)).unwrap();
    let e = feed(s, &with_context(text(2, 0, "1,2"), &ctx)).unwrap();
    assert_eq!(
        effect_points(s, 2, e.effect).unwrap(),
        [[3.0, 4.0, 5.0], [1.0, 4.0, 2.0]]
    );
    nc_session_destroy(s);
}

#[test]
fn line_both_sides_says_middle_and_mirrors_the_start() {
    let s = line(0);
    let on = feed(s, &text(1, 0, "b")).unwrap();
    assert_eq!(
        (on.transition, on.message.as_str(), on.prompt.as_str()),
        (1, "BothSides=Yes", LINE_MIDDLE)
    );
    let off = feed(s, &text(2, 0, "BothSides=No")).unwrap();
    assert_eq!(
        (off.message.as_str(), off.prompt.as_str()),
        ("BothSides=No", LINE_START)
    );
    let again = feed(s, &text(3, 0, "b=yes")).unwrap();
    assert_eq!(again.prompt, LINE_MIDDLE);
    let middle = feed(s, &text(4, 0, "1,1,1")).unwrap();
    assert_eq!(middle.prompt, LINE_END_BOTH);
    let e = feed(s, &text(5, 0, "2,1,1")).unwrap();
    // MEASURED: middle 1,1,1 and end 2,1,1 make the line 0,1,1 -> 2,1,1.
    assert_eq!(
        effect_points(s, 5, e.effect).unwrap(),
        [[0.0, 1.0, 1.0], [2.0, 1.0, 1.0]]
    );
    assert_eq!(
        e.point,
        [0.0, 1.0, 1.0],
        "the reply point is the (mirrored) start"
    );
    nc_session_destroy(s);
}

#[test]
fn line_zero_length_re_prompts_the_end_without_a_message() {
    for (a, b) in [
        (text(1, 0, "0,0,0"), text(2, 0, "0,0,0")),
        (point(1, 0, [2.0; 3]), point(2, 0, [2.0; 3])),
    ] {
        let s = line(0);
        feed(s, &a).unwrap();
        let again = feed(s, &b).unwrap();
        assert_eq!(
            (
                again.transition,
                again.prompt.as_str(),
                again.message.as_str(),
                again.effect
            ),
            (1, LINE_END, "", 0)
        );
        let e = feed(s, &text(3, 0, "1,0,0")).unwrap();
        assert_eq!(e.transition, 2);
        assert_eq!(effect_points(s, 3, e.effect).unwrap()[1], [1.0, 0.0, 0.0]);
        nc_session_destroy(s);
    }
}

#[test]
fn line_enter_and_escape_cancel_and_typos_re_prompt() {
    for (request_prefix, last) in [
        (false, input(1, 0, INPUT_ENTER)),
        (true, input(2, 0, INPUT_ENTER)),
        (true, input(2, 0, INPUT_CANCEL)),
    ] {
        let s = line(0);
        if request_prefix {
            feed(s, &text(1, 0, "0,0,0")).unwrap();
        }
        let done = feed(s, &last).unwrap();
        assert_eq!(
            (done.transition, done.message.as_str()),
            (4, "Line cancelled")
        );
        nc_session_destroy(s);
    }
    let s = line(0);
    let typo = feed(s, &text(1, 0, "x")).unwrap();
    assert_eq!(
        (typo.transition, typo.message.as_str(), typo.prompt.as_str()),
        (1, "'x' is not a number (unknown name: x)", LINE_START)
    );
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    let bare = feed(s, &text(3, 0, "5")).unwrap();
    assert!(bare
        .message
        .starts_with("a bare number is a distance constraint"));
    assert_eq!(bare.prompt, LINE_END);
    nc_session_destroy(s);
}

#[test]
fn line_modes_the_host_performs_are_unsupported_before_the_start() {
    // Normal, Perpendicular, Tangent and Extension need a host curve/surface query:
    // refused unchanged before the start point so the host can run its compatibility path.
    for typed in [
        "Normal",
        "n",
        "Perpendicular",
        "p",
        "Tangent",
        "t",
        "Extension",
        "e",
    ] {
        let s = line(0);
        assert_eq!(
            feed(s, &text(1, 0, typed)).err(),
            Some(UNSUPPORTED),
            "{typed}"
        );
        // Nothing changed: the same request id is still accepted, at the start step.
        let start = feed(s, &text(1, 0, "0,0,0")).unwrap();
        assert_eq!(start.prompt, LINE_END, "{typed}");
        nc_session_destroy(s);
    }
    // After the start point Python answers instead of switching (MEASURED on_mode),
    // for both host modes and native modes.
    let s = line(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    for (request, mode) in (2..).zip([
        "Normal",
        "Vertical",
        "Angled",
        "Tangent",
        "Perpendicular",
        "FourPoint",
        "Bisector",
        "Extension",
    ]) {
        let r = feed(s, &text(request, 0, mode)).unwrap();
        assert_eq!(
            (r.transition, r.message, r.prompt.as_str()),
            (
                1,
                format!("Line: {mode} is chosen before the start point"),
                LINE_END
            )
        );
    }
    nc_session_destroy(s);
}

const LINE_OPTS_NO: &str = "( BothSides=No  Normal  Angled  Vertical  FourPoint  Bisector  Perpendicular  Tangent  Extension ):";
const LINE_OPTS_YES: &str = "( BothSides=Yes  Normal  Angled  Vertical  FourPoint  Bisector  Perpendicular  Tangent  Extension ):";

fn approx_eq3(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
    (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol && (a[2] - b[2]).abs() <= tol
}

#[test]
fn line_vertical_uses_cplane_normal_typed_or_picked_and_both_sides() {
    // MEASURED Python LineCmd Vertical:
    // - announces Vertical mode, keeps "Start of line" (even when BothSides=Yes),
    // - typed length or picked point projects onto the active CPlane normal,
    // - zero projection re-prompts "End of line" silently,
    // - typos re-prompt with the parser's message, Enter/Esc cancels.
    let s = line(0);
    let m = feed(s, &text(1, 0, "Vertical")).unwrap();
    assert_eq!(
        (m.transition, m.message.as_str(), m.prompt.as_str()),
        (
            1,
            "Line: Vertical mode -- pick the start, then the end or a length.",
            LINE_START
        )
    );
    let typo = feed(s, &text(2, 0, "not_a_pt")).unwrap();
    assert_eq!(
        (typo.transition, typo.prompt.as_str()),
        (1, LINE_START),
        "invalid start re-prompts"
    );
    assert!(typo.message.contains("not a number"));
    let start = feed(s, &text(3, 0, "1,2,0")).unwrap();
    assert_eq!((start.transition, start.prompt.as_str()), (1, LINE_END));
    // Zero-length typed and zero-projection pick both re-prompt silently.
    let z0 = feed(s, &text(4, 0, "0")).unwrap();
    assert_eq!(
        (z0.transition, z0.prompt.as_str(), z0.message.as_str()),
        (1, LINE_END, "")
    );
    let z1 = feed(s, &point(5, 0, [9.0, 9.0, 0.0])).unwrap();
    assert_eq!(
        (z1.transition, z1.prompt.as_str(), z1.message.as_str()),
        (1, LINE_END, "")
    );
    let bad_end = feed(s, &text(6, 0, "bad")).unwrap();
    assert_eq!((bad_end.transition, bad_end.prompt.as_str()), (1, LINE_END));
    assert!(bad_end.message.contains("not a number"));
    // Picked point projects onto World Top normal (0,0,1).
    let e = feed(s, &point(7, 0, [5.0, -3.0, 4.5])).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 8));
    assert_eq!(
        effect_points(s, 7, e.effect).unwrap(),
        [[1.0, 2.0, 0.0], [1.0, 2.0, 4.5]]
    );
    let done = resolve(s, &outcome(7, e.effect, 1, OUTCOME_APPLIED, "Line1")).unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Line1")
    );
    nc_session_destroy(s);

    // Front CPlane (normal = (0,-1,0)), BothSides=Yes before Vertical:
    // BothSides does NOT keep "Middle of line" once Vertical is active; typed length 3 mirrors.
    let ctx = front("Millimeters", &[]);
    let s = line(0);
    let bs = feed(s, &with_context(text(1, 0, "b=yes"), &ctx)).unwrap();
    assert_eq!(bs.prompt, LINE_MIDDLE);
    let v = feed(s, &with_context(text(2, 0, "v"), &ctx)).unwrap();
    assert_eq!(
        v.prompt,
        format!("Start of line {LINE_OPTS_YES}"),
        "Vertical resets step 0 prompt from Middle of line to Start of line"
    );
    feed(s, &with_context(text(3, 0, "w0,4,0"), &ctx)).unwrap();
    let e = feed(s, &with_context(text(4, 0, "3"), &ctx)).unwrap();
    assert_eq!(
        effect_points(s, 4, e.effect).unwrap(),
        [[0.0, 7.0, 0.0], [0.0, 1.0, 0.0]]
    );
    nc_session_destroy(s);

    // Enter cancels cleanly in Vertical mode.
    let s = line(0);
    feed(s, &text(1, 0, "v")).unwrap();
    let c = feed(s, &input(2, 0, INPUT_ENTER)).unwrap();
    assert_eq!((c.transition, c.message.as_str()), (4, "Line cancelled"));
    nc_session_destroy(s);
}

#[test]
fn line_angled_rotates_base_about_cplane_normal_and_projects_end() {
    // MEASURED spike/test_line_modes.py: Angled 45 deg in Front CPlane,
    // base w0,0,0 -> w4,0,0, end w2,0,0 -> (0,0,0)-(1,0,1), length sqrt(2).
    let ctx = front("Millimeters", &[]);
    let s = line(0);
    let p0 = feed(s, &with_context(text(1, 0, "Angled"), &ctx)).unwrap();
    assert_eq!(
        (p0.transition, p0.message.as_str(), p0.prompt.as_str()),
        (1, "", format!("Start of base line {LINE_OPTS_NO}").as_str())
    );
    let p1 = feed(s, &with_context(text(2, 0, "w0,0,0"), &ctx)).unwrap();
    assert_eq!(p1.prompt, format!("End of base line {LINE_OPTS_NO}"));
    // Switching mode after first point is refused in place.
    let late = feed(s, &with_context(text(3, 0, "Vertical"), &ctx)).unwrap();
    assert_eq!(
        (late.transition, late.message.as_str(), late.prompt.as_str()),
        (
            1,
            "Line: Vertical is chosen before the start point",
            format!("End of base line {LINE_OPTS_NO}").as_str()
        )
    );
    let p2 = feed(s, &with_context(text(4, 0, "w4,0,0"), &ctx)).unwrap();
    assert_eq!(p2.prompt, format!("Pivot angle {LINE_OPTS_NO}"));
    // Invalid angle re-prompts Pivot angle; a pick at Pivot angle is UNSUPPORTED (unchanged).
    let bad = feed(s, &with_context(text(5, 0, "oops"), &ctx)).unwrap();
    assert_eq!(bad.prompt, format!("Pivot angle {LINE_OPTS_NO}"));
    assert!(bad.message.contains("not a number"));
    assert_eq!(
        feed(s, &point(6, 0, [1.0, 0.0, 0.0])).err(),
        Some(UNSUPPORTED)
    );
    let p3 = feed(s, &with_context(text(6, 0, "45"), &ctx)).unwrap();
    assert_eq!(p3.prompt, LINE_END);
    let e = feed(s, &with_context(text(7, 0, "w2,0,0"), &ctx)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 8));
    let pts = effect_points(s, 7, e.effect).unwrap();
    assert!(approx_eq3(pts[0], [0.0, 0.0, 0.0], 1e-12), "{pts:?}");
    assert!(approx_eq3(pts[1], [1.0, 0.0, 1.0], 1e-12), "{pts:?}");
    nc_session_destroy(s);

    // MEASURED: Angled 90 in Top with typed length 3 and BothSides=Yes -> (0,-3,0)-(0,3,0);
    // also tests switching from Vertical to Angled before the start point.
    let s = line(0);
    feed(s, &text(1, 0, "v")).unwrap();
    let sw = feed(s, &text(2, 0, "a")).unwrap();
    assert_eq!(
        (sw.transition, sw.message.as_str(), sw.prompt.as_str()),
        (1, "", format!("Start of base line {LINE_OPTS_NO}").as_str())
    );
    feed(s, &text(3, 0, "0,0,0")).unwrap();
    feed(s, &text(4, 0, "4,0,0")).unwrap();
    feed(s, &text(5, 0, "90")).unwrap();
    feed(s, &text(6, 0, "b=yes")).unwrap();
    // Zero-length end re-prompts silently.
    let z = feed(s, &text(7, 0, "0")).unwrap();
    assert_eq!(
        (z.transition, z.message.as_str(), z.prompt.as_str()),
        (1, "", LINE_END_BOTH)
    );
    let e = feed(s, &text(8, 0, "3")).unwrap();
    let pts = effect_points(s, 8, e.effect).unwrap();
    assert!(approx_eq3(pts[0], [0.0, -3.0, 0.0], 1e-12), "{pts:?}");
    assert!(approx_eq3(pts[1], [0.0, 3.0, 0.0], 1e-12), "{pts:?}");
    nc_session_destroy(s);

    // Degenerate base line finishes with Python's exact refusal.
    let s = line(0);
    feed(s, &text(1, 0, "Angled")).unwrap();
    feed(s, &text(2, 0, "1,1,0")).unwrap();
    feed(s, &text(3, 0, "1,1,0")).unwrap();
    feed(s, &text(4, 0, "45")).unwrap();
    let r = feed(s, &text(5, 0, "3")).unwrap();
    assert_eq!(
        (r.transition, r.effect, r.message.as_str()),
        (4, 0, "Line: the base line has no length")
    );
    nc_session_destroy(s);
}

#[test]
fn line_four_point_projects_onto_base_direction_from_third_point() {
    // MEASURED spike/test_line_modes.py:
    // FourPoint: base (0,0,0)-(4,0,0), start (1,2,0), end (7,5,0) -> (1,2,0)-(7,2,0).
    let s = line(0);
    let p0 = feed(s, &text(1, 0, "FourPoint")).unwrap();
    assert_eq!(
        (p0.transition, p0.message.as_str(), p0.prompt.as_str()),
        (1, "", format!("Start of base line {LINE_OPTS_NO}").as_str())
    );
    let p1 = feed(s, &text(2, 0, "0,0,0")).unwrap();
    assert_eq!(p1.prompt, format!("End of base line {LINE_OPTS_NO}"));
    let p2 = feed(s, &text(3, 0, "4,0,0")).unwrap();
    assert_eq!(p2.prompt, LINE_START);
    let bad = feed(s, &text(4, 0, "xyz")).unwrap();
    assert_eq!((bad.transition, bad.prompt.as_str()), (1, LINE_START));
    assert!(bad.message.contains("not a number"));
    let p3 = feed(s, &text(5, 0, "1,2,0")).unwrap();
    assert_eq!(p3.prompt, LINE_END);
    // Point perpendicular to base direction from (1,2,0) has zero projection -> re-prompts silently.
    let z = feed(s, &text(6, 0, "1,9,0")).unwrap();
    assert_eq!(
        (z.transition, z.message.as_str(), z.prompt.as_str()),
        (1, "", LINE_END)
    );
    let e = feed(s, &text(7, 0, "7,5,0")).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 8));
    let pts = effect_points(s, 7, e.effect).unwrap();
    assert!(approx_eq3(pts[0], [1.0, 2.0, 0.0], 1e-12), "{pts:?}");
    assert!(approx_eq3(pts[1], [7.0, 2.0, 0.0], 1e-12), "{pts:?}");
    nc_session_destroy(s);

    // Typed length with BothSides=Yes and abbreviation "f".
    let s = line(0);
    feed(s, &text(1, 0, "f")).unwrap();
    feed(s, &text(2, 0, "b=yes")).unwrap();
    feed(s, &text(3, 0, "0,0,0")).unwrap();
    feed(s, &text(4, 0, "4,0,0")).unwrap();
    feed(s, &text(5, 0, "1,2,0")).unwrap();
    let e = feed(s, &text(6, 0, "5")).unwrap();
    let pts = effect_points(s, 6, e.effect).unwrap();
    assert!(approx_eq3(pts[0], [-4.0, 2.0, 0.0], 1e-12), "{pts:?}");
    assert!(approx_eq3(pts[1], [6.0, 2.0, 0.0], 1e-12), "{pts:?}");
    nc_session_destroy(s);

    // Degenerate base line finishes with Python's exact refusal.
    let s = line(0);
    feed(s, &text(1, 0, "f")).unwrap();
    feed(s, &text(2, 0, "2,2,0")).unwrap();
    feed(s, &text(3, 0, "2,2,0")).unwrap();
    feed(s, &text(4, 0, "1,0,0")).unwrap();
    let r = feed(s, &text(5, 0, "5")).unwrap();
    assert_eq!(
        (r.transition, r.effect, r.message.as_str()),
        (4, 0, "Line: the base line has no length")
    );
    nc_session_destroy(s);
}

#[test]
fn line_bisector_bisects_angle_and_refuses_degenerate_arms_or_straight_angle() {
    // MEASURED spike/test_line_modes.py:
    // Bisector: (0,0,0), (2,0,0), (0,2,0), end (3,3,0) -> (0,0,0)-(3,3,0).
    let s = line(0);
    let p0 = feed(s, &text(1, 0, "Bisector")).unwrap();
    assert_eq!(
        (p0.transition, p0.message.as_str(), p0.prompt.as_str()),
        (
            1,
            "",
            format!("Start of bisector line {LINE_OPTS_NO}").as_str()
        )
    );
    let p1 = feed(s, &text(2, 0, "0,0,0")).unwrap();
    assert_eq!(
        p1.prompt,
        format!("Start of angle to bisect {LINE_OPTS_NO}")
    );
    let bad = feed(s, &text(3, 0, "bad")).unwrap();
    assert_eq!(
        bad.prompt,
        format!("Start of angle to bisect {LINE_OPTS_NO}")
    );
    assert!(bad.message.contains("not a number"));
    let p2 = feed(s, &text(4, 0, "2,0,0")).unwrap();
    assert_eq!(p2.prompt, format!("End of angle to bisect {LINE_OPTS_NO}"));
    let p3 = feed(s, &text(5, 0, "0,2,0")).unwrap();
    assert_eq!(p3.prompt, LINE_END);
    // Zero-length projection onto (1,1,0) re-prompts silently.
    let z = feed(s, &text(6, 0, "2,-2,0")).unwrap();
    assert_eq!(
        (z.transition, z.message.as_str(), z.prompt.as_str()),
        (1, "", LINE_END)
    );
    let e = feed(s, &text(7, 0, "3,3,0")).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 8));
    let pts = effect_points(s, 7, e.effect).unwrap();
    assert!(approx_eq3(pts[0], [0.0, 0.0, 0.0], 1e-12), "{pts:?}");
    assert!(approx_eq3(pts[1], [3.0, 3.0, 0.0], 1e-12), "{pts:?}");
    nc_session_destroy(s);

    // Abbreviation "bi" + typed length + BothSides=Yes.
    let s = line(0);
    feed(s, &text(1, 0, "bi")).unwrap();
    feed(s, &text(2, 0, "b=yes")).unwrap();
    feed(s, &text(3, 0, "0,0,0")).unwrap();
    feed(s, &text(4, 0, "1,0,0")).unwrap();
    feed(s, &text(5, 0, "0,1,0")).unwrap();
    let e = feed(s, &text(6, 0, "2")).unwrap();
    let s2 = 2.0_f64.sqrt();
    let pts = effect_points(s, 6, e.effect).unwrap();
    assert!(approx_eq3(pts[0], [-s2, -s2, 0.0], 1e-12), "{pts:?}");
    assert!(approx_eq3(pts[1], [s2, s2, 0.0], 1e-12), "{pts:?}");
    nc_session_destroy(s);

    // Zero-length arm refusal.
    let s = line(0);
    feed(s, &text(1, 0, "bi")).unwrap();
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    feed(s, &text(3, 0, "0,0,0")).unwrap();
    feed(s, &text(4, 0, "0,2,0")).unwrap();
    let r = feed(s, &text(5, 0, "3")).unwrap();
    assert_eq!(
        (r.transition, r.effect, r.message.as_str()),
        (4, 0, "Line: an arm of the angle has no length")
    );
    nc_session_destroy(s);

    // Straight (180 degree) angle refusal.
    let s = line(0);
    feed(s, &text(1, 0, "bi")).unwrap();
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    feed(s, &text(3, 0, "2,0,0")).unwrap();
    feed(s, &text(4, 0, "-2,0,0")).unwrap();
    let r = feed(s, &text(5, 0, "3")).unwrap();
    assert_eq!(
        (r.transition, r.effect, r.message.as_str()),
        (
            4,
            0,
            "Line: a straight (180 degree) angle has no single bisector"
        )
    );
    nc_session_destroy(s);
}

#[test]
fn line_refuses_a_line_that_is_not_finite() {
    // OURS: Python builds a NaN curve here (MEASURED); natively nothing is created.
    let s = line(0);
    feed(s, &text(1, 0, "b=yes")).unwrap();
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    let r = feed(s, &text(3, 0, "1e308,0,0")).unwrap();
    assert_eq!(
        (r.transition, r.effect, r.message.as_str()),
        (4, 0, "Line: the line is not finite")
    );
    nc_session_destroy(s);
    // The same end without BothSides is an ordinary, finite line.
    let s = line(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let e = feed(s, &text(2, 0, "1e308,0,0")).unwrap();
    assert_eq!(effect_points(s, 2, e.effect).unwrap()[1], [1e308, 0.0, 0.0]);
    nc_session_destroy(s);
}

fn read_line_state(s: SessionHandle) -> Result<LineStateRecord, i32> {
    let mut rec = LineStateRecord {
        version: ABI_VERSION,
        size: size_of::<LineStateRecord>() as u32,
        step_index: u32::MAX,
        pending_option: u32::MAX,
        mode: u32::MAX,
        flags: u32::MAX,
        arg_count: u32::MAX,
        reserved: 0,
        arg_kinds: [u32::MAX; 4],
        args: [[f64::NAN; 3]; 4],
        axis_origin: [f64::NAN; 3],
        axis_dir: [f64::NAN; 3],
    };
    let status = unsafe { nc_session_line_state(s, &mut rec) };
    if status == OK {
        Ok(rec)
    } else {
        Err(status)
    }
}

#[test]
fn line_state_tracks_plain_both_sides_and_retraction() {
    let s = line(0);
    let st0 = read_line_state(s).unwrap();
    assert_eq!(
        (
            st0.step_index,
            st0.pending_option,
            st0.mode,
            st0.flags,
            st0.arg_count
        ),
        (0, 0, engine::LINE_MODE_PLAIN, 0, 0)
    );
    feed(s, &text(1, 0, "b=yes")).unwrap();
    let st1 = read_line_state(s).unwrap();
    assert_eq!(
        (st1.step_index, st1.mode, st1.flags, st1.arg_count),
        (0, engine::LINE_MODE_PLAIN, engine::LINE_FLAG_BOTH_SIDES, 0)
    );
    feed(s, &text(2, 0, "1,2,3")).unwrap();
    let st2 = read_line_state(s).unwrap();
    assert_eq!(
        (
            st2.step_index,
            st2.mode,
            st2.flags,
            st2.arg_count,
            st2.arg_kinds[0]
        ),
        (
            1,
            engine::LINE_MODE_PLAIN,
            engine::LINE_FLAG_BOTH_SIDES,
            1,
            engine::LINE_ARG_POINT
        )
    );
    assert_eq!(st2.args[0], [1.0, 2.0, 3.0]);
    // Zero-length end retracts back to step 1 without losing arg 0 or BothSides.
    feed(s, &text(3, 0, "1,2,3")).unwrap();
    let st3 = read_line_state(s).unwrap();
    assert_eq!(
        (st3.step_index, st3.flags, st3.arg_count),
        (1, engine::LINE_FLAG_BOTH_SIDES, 1)
    );
    assert_eq!(st3.args[0], [1.0, 2.0, 3.0]);
    nc_session_destroy(s);
}

#[test]
fn line_state_tracks_modes_args_and_axis_in_non_world_cplane() {
    // Vertical in Front CPlane: normal is (0, -1, 0).
    let ctx = front("Millimeters", &[]);
    let s = line(0);
    feed(s, &with_context(text(1, 0, "Vertical"), &ctx)).unwrap();
    let st0 = read_line_state(s).unwrap();
    assert_eq!(
        (st0.step_index, st0.mode, st0.flags, st0.arg_count),
        (0, engine::LINE_MODE_VERTICAL, 0, 0)
    );
    feed(s, &with_context(text(2, 0, "1,2,0"), &ctx)).unwrap();
    let st1 = read_line_state(s).unwrap();
    assert_eq!(
        (
            st1.step_index,
            st1.mode,
            st1.flags,
            st1.arg_count,
            st1.arg_kinds[0]
        ),
        (
            1,
            engine::LINE_MODE_VERTICAL,
            engine::LINE_FLAG_HAS_AXIS,
            1,
            engine::LINE_ARG_POINT
        )
    );
    assert!(approx_eq3(st1.args[0], [1.0, 4.0, 2.0], 1e-12));
    assert!(approx_eq3(st1.axis_origin, [1.0, 4.0, 2.0], 1e-12));
    assert!(approx_eq3(st1.axis_dir, [0.0, -1.0, 0.0], 1e-12));
    nc_session_destroy(s);

    // Angled 45 deg in Front CPlane: base (0,0,0)->(4,0,0), axis_dir = (1/sqrt2, 0, 1/sqrt2).
    let s = line(0);
    feed(s, &with_context(text(1, 0, "Angled"), &ctx)).unwrap();
    feed(s, &with_context(text(2, 0, "w0,0,0"), &ctx)).unwrap();
    feed(s, &with_context(text(3, 0, "w4,0,0"), &ctx)).unwrap();
    let st_angle = read_line_state(s).unwrap();
    assert_eq!(
        (
            st_angle.step_index,
            st_angle.mode,
            st_angle.flags & engine::LINE_FLAG_HAS_AXIS,
            st_angle.arg_count
        ),
        (2, engine::LINE_MODE_ANGLED, 0, 2)
    );
    feed(s, &with_context(text(4, 0, "45"), &ctx)).unwrap();
    let st_end = read_line_state(s).unwrap();
    assert_eq!(
        (
            st_end.step_index,
            st_end.mode,
            st_end.flags,
            st_end.arg_count,
            st_end.arg_kinds[0],
            st_end.arg_kinds[1],
            st_end.arg_kinds[2],
        ),
        (
            3,
            engine::LINE_MODE_ANGLED,
            engine::LINE_FLAG_HAS_AXIS,
            3,
            engine::LINE_ARG_POINT,
            engine::LINE_ARG_POINT,
            engine::LINE_ARG_NUMBER,
        )
    );
    assert_eq!(st_end.args[2][0], 45.0);
    let inv_s2 = std::f64::consts::FRAC_1_SQRT_2;
    assert!(approx_eq3(st_end.axis_origin, [0.0, 0.0, 0.0], 1e-12));
    assert!(approx_eq3(st_end.axis_dir, [inv_s2, 0.0, inv_s2], 1e-12));
    nc_session_destroy(s);

    // FourPoint and Bisector also publish HAS_AXIS and exact origin/dir at step 3.
    let s = line(0);
    feed(s, &text(1, 0, "FourPoint")).unwrap();
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    feed(s, &text(3, 0, "0,4,0")).unwrap();
    feed(s, &text(4, 0, "5,6,0")).unwrap();
    let st_fp = read_line_state(s).unwrap();
    assert_eq!(
        (st_fp.step_index, st_fp.mode, st_fp.flags),
        (3, engine::LINE_MODE_FOUR_POINT, engine::LINE_FLAG_HAS_AXIS)
    );
    assert!(approx_eq3(st_fp.axis_origin, [5.0, 6.0, 0.0], 1e-12));
    assert!(approx_eq3(st_fp.axis_dir, [0.0, 1.0, 0.0], 1e-12));
    nc_session_destroy(s);

    let s = line(0);
    feed(s, &text(1, 0, "Bisector")).unwrap();
    feed(s, &text(2, 0, "1,2,0")).unwrap();
    feed(s, &text(3, 0, "3,2,0")).unwrap();
    feed(s, &text(4, 0, "1,4,0")).unwrap();
    let st_bi = read_line_state(s).unwrap();
    assert_eq!(
        (st_bi.step_index, st_bi.mode, st_bi.flags),
        (3, engine::LINE_MODE_BISECTOR, engine::LINE_FLAG_HAS_AXIS)
    );
    assert!(approx_eq3(st_bi.axis_origin, [1.0, 2.0, 0.0], 1e-12));
    assert!(approx_eq3(st_bi.axis_dir, [inv_s2, inv_s2, 0.0], 1e-12));
    nc_session_destroy(s);
}

#[test]
fn line_state_validates_record_and_rejects_non_line_or_stale() {
    assert_eq!(
        unsafe { nc_session_line_state(SessionHandle::default(), ptr::null_mut()) },
        MALFORMED
    );
    let s = line(0);
    let mut rec = LineStateRecord {
        version: ABI_VERSION + 1,
        size: size_of::<LineStateRecord>() as u32,
        step_index: 0,
        pending_option: 0,
        mode: 0,
        flags: 0,
        arg_count: 0,
        reserved: 0,
        arg_kinds: [0; 4],
        args: [[0.0; 3]; 4],
        axis_origin: [0.0; 3],
        axis_dir: [0.0; 3],
    };
    assert_eq!(
        unsafe { nc_session_line_state(s, &mut rec) },
        VERSION_MISMATCH
    );
    rec.version = ABI_VERSION;
    rec.reserved = 1;
    assert_eq!(unsafe { nc_session_line_state(s, &mut rec) }, MALFORMED);
    rec.reserved = 0;
    rec.size -= 4;
    assert_eq!(unsafe { nc_session_line_state(s, &mut rec) }, MALFORMED);
    rec.size = size_of::<LineStateRecord>() as u32;
    nc_session_destroy(s);
    assert_eq!(unsafe { nc_session_line_state(s, &mut rec) }, STALE);

    let (pt, _) = create_command(1, 0, &top(&[]));
    assert_eq!(unsafe { nc_session_line_state(pt, &mut rec) }, UNSUPPORTED);
    nc_session_destroy(pt);
}

#[test]
fn effect_points_report_capacity_and_refuse_malformed_records() {
    let s = line(0);
    assert_eq!(effect_points(s, 1, 1).err(), Some(STALE), "nothing pending");
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let e = feed(s, &text(2, 0, "1,2,3")).unwrap().effect;
    let mut small = [[f64::NAN; 3]; 1];
    let mut record = points_record(2, e, &mut small);
    assert_eq!(
        unsafe { nc_session_effect_points(s, &mut record) },
        CAPACITY
    );
    assert_eq!(record.count, 2);
    assert!(small[0][0].is_nan(), "nothing copied on CAPACITY");
    let mut none = points_record(2, e, &mut []);
    assert_eq!(unsafe { nc_session_effect_points(s, &mut none) }, CAPACITY);
    let mut bad = points_record(2, e, &mut small);
    bad.points = ptr::null_mut();
    assert_eq!(unsafe { nc_session_effect_points(s, &mut bad) }, MALFORMED);
    let mut bad = points_record(2, e, &mut small);
    bad.reserved = 1;
    assert_eq!(unsafe { nc_session_effect_points(s, &mut bad) }, MALFORMED);
    let mut bad = points_record(2, e, &mut small);
    bad.size -= 1;
    assert_eq!(unsafe { nc_session_effect_points(s, &mut bad) }, MALFORMED);
    let mut bad = points_record(2, e, &mut small);
    bad.version = 2;
    assert_eq!(
        unsafe { nc_session_effect_points(s, &mut bad) },
        VERSION_MISMATCH
    );
    assert_eq!(
        unsafe { nc_session_effect_points(s, ptr::null_mut()) },
        MALFORMED
    );
    assert_eq!(
        effect_points(s, 1, e).err(),
        Some(STALE),
        "request mismatch"
    );
    assert_eq!(
        effect_points(s, 2, e + 1).err(),
        Some(STALE),
        "unknown effect"
    );
    assert_eq!(
        effect_points(s, 2, e).unwrap().len(),
        2,
        "refusals changed nothing"
    );
    nc_session_destroy(s);
    assert_eq!(
        effect_points(s, 2, e).err(),
        Some(STALE),
        "destroyed session"
    );

    // CREATE_POINT carries its one point; selection effects carry none.
    let (p, _) = create(0);
    let e = feed(p, &point(1, 0, [7.0, 8.0, 9.0])).unwrap().effect;
    assert_eq!(effect_points(p, 1, e).unwrap(), [[7.0, 8.0, 9.0]]);
    nc_session_destroy(p);
    let selected = ["A"];
    let r = refs(&selected);
    let ctx = top(&r);
    let (d, first) = create_delete(0, &ctx);
    assert_eq!(
        effect_points(d, 0, first.effect).unwrap(),
        Vec::<[f64; 3]>::new()
    );
    nc_session_destroy(d);
}

// ------------------------------------------------------------------ Copy (#224)
// MEASURED by driving the real Python `CopyCmd` in the Blender host on 2026-12-03.
const COPY_OPTIONS: &str =
    "( Vertical  InPlace  FromLastPoint=No  UseLastDistance=No  UseLastDirection=No ):";

fn copy_prompt(base: &str) -> String {
    format!("{base} {COPY_OPTIONS}")
}

#[test]
fn copy_collects_every_destination_and_builds_them_on_enter() {
    let selected = ["Point1", "Line1"];
    let r = refs(&selected);
    let ctx = top(&r);
    let (s, first) = create_command(9, 4, &ctx);
    assert_eq!(
        (first.transition, first.prompt),
        (
            1,
            copy_prompt("Point to copy from. Press Enter to use bounding box center")
        )
    );
    let from = feed(s, &with_context(text(1, 4, "1,1,0"), &ctx)).unwrap();
    assert_eq!(from.prompt, copy_prompt("Point to copy to"));
    let one = feed(s, &with_context(text(2, 4, "6,1,0"), &ctx)).unwrap();
    assert_eq!(
        (one.transition, one.message.as_str(), one.prompt),
        (
            1,
            "pick another point to copy to, or Enter to end",
            copy_prompt("Point to copy to. Press Enter when done")
        )
    );
    // A pick, then a relative point read from the previous TO point (OURS).
    feed(s, &with_context(point(3, 4, [1.0, 1.0, 2.0]), &ctx)).unwrap();
    feed(s, &with_context(text(4, 4, "r1,0,0"), &ctx)).unwrap();
    let typo = feed(s, &with_context(text(5, 4, "x"), &ctx)).unwrap();
    assert_eq!(typo.message, "'x' is not a number (unknown name: x)");
    let e = feed(s, &with_context(input(6, 4, INPUT_ENTER), &ctx)).unwrap();
    assert_eq!(
        (e.transition, e.effect_kind),
        (2, 9),
        "NC_EFFECT_COPY_OBJECTS"
    );
    assert_eq!((e.point, e.effect_revision), ([5.0, 0.0, 0.0], 4));
    assert_eq!(effect_names(s, 6, e.effect).unwrap(), ["Point1", "Line1"]);
    assert_eq!(
        effect_points(s, 6, e.effect).unwrap(),
        [[5.0, 0.0, 0.0], [0.0, 0.0, 2.0], [1.0, 0.0, 2.0]]
    );
    let c = claim(s, 6, e.effect, 4).unwrap();
    assert_eq!((c.effect_kind, c.point), (9, [5.0, 0.0, 0.0]));
    let names = "Copy1, Copy2, Copy3, Copy4, Copy5, Copy6";
    assert_eq!(
        resolve(s, &outcome(6, e.effect, 4, OUTCOME_APPLIED, names)).unwrap_err(),
        MALFORMED,
        "a created copy must advance the revision"
    );
    assert_eq!(
        resolve(
            s,
            &outcome(6, e.effect, 5, OUTCOME_APPLIED, &format!("{names}, Copy7"))
        )
        .unwrap_err(),
        MALFORMED,
        "no more copies than names x vectors"
    );
    assert_eq!(
        resolve(s, &outcome(6, e.effect, 5, OUTCOME_APPLIED, "Copy1, ")).unwrap_err(),
        MALFORMED,
        "every copy has a name"
    );
    assert_eq!(
        resolve(s, &outcome(6, e.effect, 5, OUTCOME_APPLIED, "")).unwrap_err(),
        MALFORMED,
        "nothing created must not advance the revision"
    );
    let done = resolve(s, &outcome(6, e.effect, 5, OUTCOME_APPLIED, names)).unwrap();
    assert_eq!(
        (done.transition, done.message),
        (3, format!("Created 6 copy(ies): {names}"))
    );
    nc_session_destroy(s);
}

#[test]
fn copy_without_destinations_ends_and_nothing_copied_stays_at_base() {
    let selected = ["A"];
    let r = refs(&selected);
    let ctx = top(&r);
    let (s, _) = create_command(9, 0, &ctx);
    feed(s, &with_context(text(1, 0, "0,0,0"), &ctx)).unwrap();
    let none = feed(s, &with_context(text(2, 0, "  "), &ctx)).unwrap();
    assert_eq!(
        (none.transition, none.effect, none.message.as_str()),
        (4, 0, "Copy: no destination point given")
    );
    nc_session_destroy(s);
    // A zero vector is a real copy in place (MEASURED); zero created resolves at base.
    let (s, _) = create_command(9, 2, &ctx);
    feed(s, &with_context(text(1, 2, "0,0,0"), &ctx)).unwrap();
    feed(s, &with_context(text(2, 2, "0,0,0"), &ctx)).unwrap();
    let e = feed(s, &with_context(input(3, 2, INPUT_ENTER), &ctx)).unwrap();
    assert_eq!(effect_points(s, 3, e.effect).unwrap(), [[0.0; 3]]);
    assert_eq!(
        resolve(s, &outcome(3, e.effect, 3, OUTCOME_APPLIED, "")).unwrap_err(),
        MALFORMED
    );
    let done = resolve(s, &outcome(3, e.effect, 2, OUTCOME_APPLIED, "")).unwrap();
    assert_eq!(done.message, "Created 0 copy(ies): ");
    nc_session_destroy(s);
}

#[test]
fn copy_escape_cancels_with_destinations_collected() {
    let selected = ["A"];
    let r = refs(&selected);
    let ctx = top(&r);
    let (s, _) = create_command(9, 0, &ctx);
    feed(s, &with_context(text(1, 0, "0,0,0"), &ctx)).unwrap();
    feed(s, &with_context(text(2, 0, "1,0,0"), &ctx)).unwrap();
    let esc = feed(s, &with_context(input(3, 0, INPUT_CANCEL), &ctx)).unwrap();
    assert_eq!(
        (esc.transition, esc.effect, esc.message.as_str()),
        (4, 0, "Copy cancelled")
    );
    nc_session_destroy(s);
    // Typed names with nothing selected, then an empty confirm cancels.
    let (s, first) = create_command(9, 0, ptr::null());
    assert_eq!(first.prompt, copy_prompt("Select objects to copy"));
    let added = feed(s, &text(1, 0, "point1")).unwrap();
    assert_eq!(
        added.message,
        "point1 added (1 so far) -- press Enter when done"
    );
    feed(s, &input(2, 0, INPUT_ENTER)).unwrap();
    feed(s, &text(3, 0, "0,0,0")).unwrap();
    feed(s, &text(4, 0, "0,0,1")).unwrap();
    let e = feed(s, &input(5, 0, INPUT_ENTER)).unwrap();
    assert_eq!(
        effect_names(s, 5, e.effect).unwrap(),
        ["point1"],
        "OURS: typed names honored"
    );
    nc_session_destroy(s);
    let (s, _) = create_command(9, 0, ptr::null());
    let empty = feed(s, &input(1, 0, INPUT_ENTER)).unwrap();
    assert_eq!(
        (empty.transition, empty.message.as_str()),
        (4, "Copy cancelled")
    );
    nc_session_destroy(s);
}

#[test]
fn copy_vertical_inplace_and_toggle_options_run_natively() {
    let selected = ["A"];
    let r = refs(&selected);
    let ctx = top(&r);
    let fr = front("Millimeters", &r);

    // 1. Copy Vertical projects each destination onto the active CPlane normal.
    let (s, _) = create_command(9, 1, &ctx);
    let v = feed(s, &with_context(text(1, 1, "Vertical"), &ctx)).unwrap();
    assert_eq!(
        (v.transition, v.message.as_str()),
        (
            1,
            "Copy: Vertical -- copies are constrained along the CPlane normal"
        )
    );
    feed(s, &with_context(text(2, 1, "0,0,0"), &ctx)).unwrap();
    feed(s, &with_context(text(3, 1, "3,4,2"), &ctx)).unwrap();
    // CPlane changes to Front (-Y normal) before the second copy.
    feed(s, &with_context(point(4, 1, [9.0, -5.0, 7.0]), &fr)).unwrap();
    let e = feed(s, &with_context(input(5, 1, INPUT_ENTER), &fr)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 9));
    assert_eq!(
        effect_points(s, 5, e.effect).unwrap(),
        [[0.0, 0.0, 2.0], [0.0, -5.0, 0.0]]
    );
    nc_session_destroy(s);

    // 2. Copy InPlace with preselection immediately emits a zero-delta copy.
    let (s, _) = create_command(9, 2, &ctx);
    let e = feed(s, &with_context(text(1, 2, "InPlace"), &ctx)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 9));
    assert_eq!(effect_names(s, 1, e.effect).unwrap(), ["A"]);
    assert_eq!(effect_points(s, 1, e.effect).unwrap(), [[0.0, 0.0, 0.0]]);
    nc_session_destroy(s);

    // 3. Copy InPlace before selection arms in-place mode and executes when selection finishes.
    let (s, _) = create_command(9, 2, ptr::null());
    let arm = feed(s, &text(1, 2, "InPlace")).unwrap();
    assert_eq!(
        (arm.transition, arm.message.as_str()),
        (1, "Copy: InPlace -- duplicate at the original location")
    );
    feed(s, &text(2, 2, "A")).unwrap();
    let e = feed(s, &input(3, 2, INPUT_ENTER)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 9));
    assert_eq!(effect_names(s, 3, e.effect).unwrap(), ["A"]);
    assert_eq!(effect_points(s, 3, e.effect).unwrap(), [[0.0, 0.0, 0.0]]);
    nc_session_destroy(s);

    // 4. Copy InPlace armed before selection is cleared by Vertical.
    let (s, _) = create_command(9, 2, ptr::null());
    feed(s, &text(1, 2, "InPlace")).unwrap();
    feed(s, &text(2, 2, "Vertical")).unwrap();
    feed(s, &text(3, 2, "A")).unwrap();
    let from = feed(s, &input(4, 2, INPUT_ENTER)).unwrap();
    assert_eq!(
        from.transition, 1,
        "Vertical cleared InPlace so selection advances to FROM"
    );
    nc_session_destroy(s);

    // 5. Copy FromLastPoint uses the previous destination as base (incremental displacement).
    let (s, _) = create_command(9, 3, &ctx);
    let flp = feed(s, &with_context(text(1, 3, "f"), &ctx)).unwrap();
    assert_eq!(
        (flp.transition, flp.message.as_str()),
        (1, "FromLastPoint=Yes")
    );
    assert!(flp.prompt.contains("FromLastPoint=Yes"), "{}", flp.prompt);
    feed(s, &with_context(text(2, 3, "0,0,0"), &ctx)).unwrap();
    feed(s, &with_context(text(3, 3, "5,0,0"), &ctx)).unwrap();
    feed(s, &with_context(text(4, 3, "8,0,0"), &ctx)).unwrap();
    // Toggle off mid-TO step.
    let off = feed(s, &with_context(text(5, 3, "FromLastPoint=No"), &ctx)).unwrap();
    assert_eq!(
        (off.transition, off.message.as_str()),
        (1, "FromLastPoint=No")
    );
    feed(s, &with_context(text(6, 3, "10,0,0"), &ctx)).unwrap();
    let e = feed(s, &with_context(input(7, 3, INPUT_ENTER), &ctx)).unwrap();
    assert_eq!(
        effect_points(s, 7, e.effect).unwrap(),
        [[5.0, 0.0, 0.0], [3.0, 0.0, 0.0], [10.0, 0.0, 0.0]]
    );
    nc_session_destroy(s);

    // 6. Copy UseLastDistance preserves the previous copy's length.
    let (s, _) = create_command(9, 3, &ctx);
    feed(s, &with_context(text(1, 3, "0,0,0"), &ctx)).unwrap();
    feed(s, &with_context(text(2, 3, "3,4,0"), &ctx)).unwrap();
    let uld = feed(s, &with_context(text(3, 3, "UseLastDistance"), &ctx)).unwrap();
    assert_eq!(
        (uld.transition, uld.message.as_str()),
        (1, "UseLastDistance=Yes")
    );
    feed(s, &with_context(text(4, 3, "0,10,0"), &ctx)).unwrap();
    let e = feed(s, &with_context(input(5, 3, INPUT_ENTER), &ctx)).unwrap();
    assert_eq!(
        effect_points(s, 5, e.effect).unwrap(),
        [[3.0, 4.0, 0.0], [0.0, 5.0, 0.0]]
    );
    nc_session_destroy(s);

    // 7. Copy UseLastDirection preserves the previous copy's direction.
    let (s, _) = create_command(9, 3, &ctx);
    feed(s, &with_context(text(1, 3, "0,0,0"), &ctx)).unwrap();
    feed(s, &with_context(text(2, 3, "3,4,0"), &ctx)).unwrap();
    let uldr = feed(s, &with_context(text(3, 3, "UseLastDirection"), &ctx)).unwrap();
    assert_eq!(
        (uldr.transition, uldr.message.as_str()),
        (1, "UseLastDirection=Yes")
    );
    feed(s, &with_context(text(4, 3, "10,0,0"), &ctx)).unwrap();
    let e = feed(s, &with_context(input(5, 3, INPUT_ENTER), &ctx)).unwrap();
    assert_eq!(
        effect_points(s, 5, e.effect).unwrap(),
        [[3.0, 4.0, 0.0], [6.0, 8.0, 0.0]]
    );
    nc_session_destroy(s);

    // 8. Copy UseLastDistance + UseLastDirection combined reproduces the previous vector.
    let (s, _) = create_command(9, 3, &ctx);
    feed(s, &with_context(text(1, 3, "0,0,0"), &ctx)).unwrap();
    feed(s, &with_context(text(2, 3, "3,4,0"), &ctx)).unwrap();
    feed(s, &with_context(text(3, 3, "UseLastDistance=Yes"), &ctx)).unwrap();
    feed(s, &with_context(text(4, 3, "UseLastDirection=Yes"), &ctx)).unwrap();
    feed(s, &with_context(text(5, 3, "0,10,0"), &ctx)).unwrap();
    let e = feed(s, &with_context(input(6, 3, INPUT_ENTER), &ctx)).unwrap();
    assert_eq!(
        effect_points(s, 6, e.effect).unwrap(),
        [[3.0, 4.0, 0.0], [3.0, 4.0, 0.0]]
    );
    nc_session_destroy(s);

    // 9. Ambiguity and invalid option values answer natively at both FROM and TO steps.
    let (s, _) = create_command(9, 0, &ctx);
    let ambiguous = feed(s, &with_context(text(1, 0, "Use"), &ctx)).unwrap();
    assert_eq!(
        ambiguous.message,
        "'Use' is ambiguous (UseLastDistance, UseLastDirection)"
    );
    feed(s, &with_context(text(2, 0, "0,0,0"), &ctx)).unwrap();
    let amb_to = feed(s, &with_context(text(3, 0, "Use"), &ctx)).unwrap();
    assert_eq!(
        amb_to.message,
        "'Use' is ambiguous (UseLastDistance, UseLastDirection)"
    );
    let bad_val = feed(s, &with_context(text(4, 0, "FromLastPoint=maybe"), &ctx)).unwrap();
    assert_eq!(
        bad_val.message,
        "FromLastPoint expects Yes or No (got 'maybe')"
    );
    let mode_val = feed(s, &with_context(text(5, 0, "Vertical=1"), &ctx)).unwrap();
    assert_eq!(mode_val.message, "Vertical does not take a value");
    nc_session_destroy(s);
}

// ------------------------------------------- Rotate (#225), Scale (#226), Mirror (#227)
// MEASURED by driving the real Python RotateCmd/ScaleCmd/MirrorCmd in the Blender host on
// 2026-12-03; every matrix below is Python's own `_compute` result, written as hex floats.
fn hex(s: &str) -> f64 {
    let (neg, body) = s.strip_prefix('-').map_or((false, s), |b| (true, b));
    let body = body.strip_prefix("0x").unwrap();
    let (mantissa, exp) = body.split_once('p').unwrap();
    let (int, frac) = mantissa.split_once('.').unwrap();
    let mut v = int.parse::<u64>().unwrap() as f64;
    let mut scale = 1.0 / 16.0;
    for c in frac.chars() {
        v += c.to_digit(16).unwrap() as f64 * scale;
        scale /= 16.0;
    }
    let v = v * 2f64.dpowi(exp.parse::<i32>().unwrap());
    if neg {
        -v
    } else {
        v
    }
}

fn columns(m: [[&str; 3]; 4]) -> Vec<[f64; 3]> {
    m.iter()
        .map(|c| [hex(c[0]), hex(c[1]), hex(c[2])])
        .collect()
}

const ZERO: &str = "0x0.0p+0";
const ONE: &str = "0x1.0p+0";

/// Drive a transform command over `lines` with "P" preselected; the reply to the last.
/// Rotate remembers Copy after a committed rotation (process state, MEASURED reference): the
/// tests that start Rotate run one at a time, and the one committing Copy=Yes restores No.
static ROTATE_COPY: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn rotate_lock() -> std::sync::MutexGuard<'static, ()> {
    ROTATE_COPY.lock().unwrap_or_else(|e| e.into_inner())
}

fn transform(command: u32, lines: &[&str]) -> (SessionHandle, Seen) {
    let selected = ["P"];
    let r = refs(&selected);
    let ctx = top(&r);
    let (s, _) = create_command(command, 3, &ctx);
    let mut last = None;
    for (i, line) in lines.iter().enumerate() {
        last = Some(feed(s, &with_context(text(i as u64 + 1, 3, line), &ctx)).unwrap());
    }
    (s, last.unwrap())
}

#[test]
fn transform_matrices_are_pythons_exactly() {
    let _rotate = rotate_lock();
    type Case<'a> = (u32, &'a [&'a str], [[&'a str; 3]; 4]);
    let cases: [Case; 10] = [
        // 131 degrees: math.radians(131) = 131 * (pi / 180) differs from 131 * pi / 180.
        (
            10,
            &["1,1,0", "131"],
            [
                ["-0x1.4fe6f81384fd3p-1", "0x1.82694b4a11c38p-1", ZERO],
                ["-0x1.82694b4a11c38p-1", "-0x1.4fe6f81384fd3p-1", ZERO],
                [ZERO, ZERO, ONE],
                ["0x1.349410d765b03p+1", "0x1.cd7dacc97339bp-1", ZERO],
            ],
        ),
        (
            10,
            &["1,1,0", "30"],
            [
                ["0x1.bb67ae8584cabp-1", "0x1.fffffffffffffp-2", ZERO],
                ["-0x1.fffffffffffffp-2", "0x1.bb67ae8584cabp-1", ZERO],
                [ZERO, ZERO, ONE],
                ["0x1.4498517a7b354p-1", "-0x1.76cf5d0b09954p-2", ZERO],
            ],
        ),
        (
            10,
            &["1,1,0", "2,1,0", "1,3,0"],
            [
                ["0x1.1a62633145c07p-54", ONE, ZERO],
                ["-0x1.0p+0", "0x1.1a62633145c07p-54", ZERO],
                [ZERO, ZERO, ONE],
                ["0x1.0p+1", ZERO, ZERO],
            ],
        ),
        (
            10,
            &["0.5,-0.25,2", "1e-3"],
            [
                ["0x1.fffffffeb111dp-1", "0x1.24d15211536dbp-16", ZERO],
                ["-0x1.24d15211536dbp-16", "0x1.fffffffeb111dp-1", ZERO],
                [ZERO, ZERO, ONE],
                ["-0x1.24d0032320000p-18", "-0x1.24d1a5cce0000p-17", ZERO],
            ],
        ),
        (
            11,
            &["1,2,0", "2.5"],
            [
                ["0x1.4p+1", ZERO, ZERO],
                [ZERO, "0x1.4p+1", ZERO],
                [ZERO, ZERO, "0x1.4p+1"],
                ["-0x1.8p+0", "-0x1.8p+1", ZERO],
            ],
        ),
        (
            11,
            &["1,2,0", "3,2,0", "7"],
            [
                ["0x1.cp+1", ZERO, ZERO],
                [ZERO, "0x1.cp+1", ZERO],
                [ZERO, ZERO, "0x1.cp+1"],
                ["-0x1.4p+1", "-0x1.4p+2", ZERO],
            ],
        ),
        (
            11,
            &["1,2,0", "3,2,0", "1,6,0"],
            [
                ["0x1.0p+1", ZERO, ZERO],
                [ZERO, "0x1.0p+1", ZERO],
                [ZERO, ZERO, "0x1.0p+1"],
                ["-0x1.0p+0", "-0x1.0p+1", ZERO],
            ],
        ),
        (
            11,
            &["0,0,0", "0.3"],
            [
                ["0x1.3333333333333p-2", ZERO, ZERO],
                [ZERO, "0x1.3333333333333p-2", ZERO],
                [ZERO, ZERO, "0x1.3333333333333p-2"],
                [ZERO, ZERO, ZERO],
            ],
        ),
        (
            12,
            &["0,0,0", "1,1,0"],
            [
                ["0x1.0p-52", "0x1.ffffffffffffep-1", ZERO],
                ["0x1.ffffffffffffep-1", "0x1.0p-52", ZERO],
                [ZERO, ZERO, ONE],
                [ZERO, ZERO, ZERO],
            ],
        ),
        (
            12,
            &["0.3,0.7,0", "2.1,-1.9,0"],
            [
                ["-0x1.6872b020c49b4p-2", "-0x1.df3b645a1cac0p-1", ZERO],
                ["-0x1.df3b645a1cac0p-1", "0x1.6872b020c49b8p-2", ZERO],
                [ZERO, ZERO, ONE],
                ["0x1.0f9096bb98c7dp+0", "0x1.780346dc5d639p-1", ZERO],
            ],
        ),
    ];
    for (command, lines, want) in cases {
        let (s, e) = transform(command, lines);
        let kind = if command == 12 { 11 } else { 10 };
        assert_eq!((e.transition, e.effect_kind), (2, kind), "{lines:?}");
        let points = effect_points(s, e.request, e.effect).unwrap();
        let bits = |v: &[[f64; 3]]| v.iter().flatten().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(
            bits(&points[..4]),
            bits(&columns(want)),
            "{command} {lines:?}"
        );
        assert_eq!(effect_names(s, e.request, e.effect).unwrap(), ["P"]);
        if command == 10 {
            assert_eq!(points.len(), 5, "Rotate's centre follows the matrix");
        }
        nc_session_destroy(s);
    }
}

#[test]
fn transform_prompts_refusals_and_outcomes_match_python() {
    let _rotate = rotate_lock();
    // Prompts (MEASURED), the added second reference step and its Enter.
    let selected = ["P"];
    let r = refs(&selected);
    let ctx = top(&r);
    for (command, first, rest) in [
        (
            10,
            "Center of rotation ( Copy=No  UseLastCenter ):",
            "Angle or first reference point ( Copy=No  UseLastCenter ):",
        ),
        (
            11,
            "Base point. Press Enter for automatic. ( Copy=No  Rigid=No ):",
            "Scale factor or first reference point <1> ( Copy=No  Rigid=No ):",
        ),
        (
            12,
            "Start of mirror plane ( 3Point  Copy=Yes  XAxis  YAxis  ZAxis  Object ):",
            "End of mirror plane ( Copy=Yes ):",
        ),
    ] {
        let (s, begin) = create_command(command, 0, &ctx);
        assert_eq!(begin.prompt, first);
        assert_eq!(
            feed(s, &with_context(text(1, 0, "1,1,0"), &ctx))
                .unwrap()
                .prompt,
            rest
        );
        nc_session_destroy(s);
    }
    let (s, second) = transform(10, &["1,1,0", "2,1,0"]);
    assert_eq!(
        (
            second.transition,
            second.message.as_str(),
            second.prompt.as_str()
        ),
        (1, "", "Second reference point ( Copy=No  UseLastCenter ):")
    );
    let typo = feed(s, &with_context(text(3, 3, "5"), &top(&refs(&["P"])))).unwrap();
    assert!(typo
        .message
        .starts_with("a bare number is a distance constraint"));
    let cancel = feed(s, &input(4, 3, INPUT_ENTER)).unwrap();
    assert_eq!(
        (cancel.transition, cancel.message.as_str()),
        (4, "Rotate cancelled")
    );
    nc_session_destroy(s);
    // Refusals end the command with Python's words; nothing is effected.
    for (command, lines, message) in [
        (
            11,
            &["1,2,0", "0"][..],
            "Scale: a scale factor of 0 would collapse the objects to a point",
        ),
        (
            11,
            &["1,2,0", "1,2,0", "3,3,0"][..],
            "Scale: the first reference point is at the base point",
        ),
        (
            11,
            &["1,2,0", "3,2,0", "0"][..],
            "Scale: a scale factor of 0 would collapse the objects to a point",
        ),
        (
            10,
            &["1,1,0", "1,1,5", "2,2,0"][..],
            "Rotate: a reference point lies on the rotation axis",
        ),
        // MEASURED (live session 3): a mirror line along the CPlane normal ends silently.
        (12, &["1,1,0", "1,1,5"][..], ""),
    ] {
        let (s, done) = transform(command, lines);
        assert_eq!(
            (done.transition, done.effect, done.message.as_str()),
            (4, 0, message)
        );
        nc_session_destroy(s);
    }
    // Options the host performs are Unsupported (unchanged); declared ones refuse natively.
    for (command, name) in [(11, "Scale"), (12, "Mirror")] {
        let (s, _) = create_command(command, 0, &ctx);
        // SubCrv is hidden at the point prompts but still refused by its full name.
        let r = feed(s, &with_context(text(1, 0, "SubCrv"), &ctx)).unwrap();
        assert_eq!(
            r.message,
            format!("{name}: the SubCrv option is not implemented yet")
        );
        nc_session_destroy(s);
    }
    // Outcomes: in-place transforms resolve by count, Mirror's copies by names.
    for (command, text_, revision, message) in [
        (10, "1", 3, "Rotated 1 object(s)"),
        (11, "1", 3, "Scaled 1 object(s)"),
        (12, "Mirror1", 4, "Mirrored 1 copy(ies): Mirror1"),
    ] {
        let lines: &[&str] = if command == 10 {
            &["1,1,0", "30"]
        } else if command == 11 {
            &["1,2,0", "2"]
        } else {
            &["0,0,0", "1,1,0"]
        };
        let (s, e) = transform(command, lines);
        assert_eq!(
            resolve(
                s,
                &outcome(
                    e.request,
                    e.effect,
                    revision,
                    OUTCOME_APPLIED,
                    if command == 12 {
                        "Mirror1, Mirror2"
                    } else {
                        "2"
                    }
                )
            )
            .unwrap_err(),
            MALFORMED,
            "no more than one per name"
        );
        let done = resolve(
            s,
            &outcome(e.request, e.effect, revision, OUTCOME_APPLIED, text_),
        )
        .unwrap();
        assert_eq!((done.transition, done.message.as_str()), (3, message));
        nc_session_destroy(s);
    }
}

#[test]
fn scale_copy_rigid_and_enter_factor_traces_match_python() {
    let selected = ["P"];
    let r = refs(&selected);
    let ctx = top(&r);

    // 1. Scale Copy=Yes (Rigid=No): COPY_TRANSFORMED (11), exact same matrix, "Scaled N copy(ies): ...".
    let (s, e) = transform(11, &["1,2,0", "Copy", "2.5"]);
    assert_eq!((e.transition, e.effect_kind), (2, 11));
    assert_eq!(effect_names(s, e.request, e.effect).unwrap(), ["P"]);
    let scale_matrix = effect_points(s, e.request, e.effect).unwrap();
    assert_eq!(scale_matrix.len(), 4);
    assert_eq!(
        resolve(
            s,
            &outcome(e.request, e.effect, 3, OUTCOME_APPLIED, "Scale1")
        )
        .unwrap_err(),
        MALFORMED,
        "a created copy must advance the revision"
    );
    assert_eq!(
        resolve(
            s,
            &outcome(e.request, e.effect, 4, OUTCOME_APPLIED, "Scale1, Scale2")
        )
        .unwrap_err(),
        MALFORMED,
        "at most one copy per selected name"
    );
    let done = resolve(
        s,
        &outcome(e.request, e.effect, 4, OUTCOME_APPLIED, "Scale1"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Scaled 1 copy(ies): Scale1")
    );
    nc_session_destroy(s);

    // 2. Scale Rigid=Yes (Copy=No): RIGID_TRANSFORM_OBJECTS (13), exact matrix, "Moved N object(s) rigidly".
    let (s, e) = transform(11, &["r", "1,2,0", "2.5"]);
    assert_eq!((e.transition, e.effect_kind), (2, 13));
    assert_eq!(effect_names(s, e.request, e.effect).unwrap(), ["P"]);
    assert_eq!(
        effect_points(s, e.request, e.effect).unwrap(),
        scale_matrix,
        "Rigid carries the exact same scale matrix bitwise"
    );
    let c = claim(s, e.request, e.effect, 3).unwrap();
    assert_eq!(
        (c.effect_kind, c.effect_revision, c.point),
        (13, 3, [0.0; 3])
    );
    assert_eq!(
        resolve(s, &outcome(e.request, e.effect, 3, OUTCOME_APPLIED, "2")).unwrap_err(),
        MALFORMED,
        "count bounded by selected names"
    );
    let done = resolve(s, &outcome(e.request, e.effect, 3, OUTCOME_APPLIED, "1")).unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Moved 1 object(s) rigidly")
    );
    nc_session_destroy(s);

    // 3. Scale Copy=Yes + Rigid=Yes: COPY_RIGID_TRANSFORMED (14), "Moved N copy(ies) rigidly: ...".
    let (s, e) = transform(11, &["Copy=Yes", "1,2,0", "Rigid=Yes", "2.5"]);
    assert_eq!((e.transition, e.effect_kind), (2, 14));
    assert_eq!(effect_names(s, e.request, e.effect).unwrap(), ["P"]);
    assert_eq!(effect_points(s, e.request, e.effect).unwrap(), scale_matrix);
    let c = claim(s, e.request, e.effect, 3).unwrap();
    assert_eq!(
        (c.effect_kind, c.effect_revision, c.point),
        (14, 3, [0.0; 3])
    );
    assert_eq!(
        resolve(
            s,
            &outcome(e.request, e.effect, 3, OUTCOME_APPLIED, "Scale1")
        )
        .unwrap_err(),
        MALFORMED,
        "a rigid copy must advance the revision"
    );
    let done = resolve(
        s,
        &outcome(e.request, e.effect, 4, OUTCOME_APPLIED, "Scale1"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Moved 1 copy(ies) rigidly: Scale1")
    );
    nc_session_destroy(s);

    // 4. Toggling Copy/Rigid back to No returns to TRANSFORM_OBJECTS (10); toggling at Second reference point works.
    let (s, begin) = create_command(11, 3, &ctx);
    assert_eq!(
        begin.prompt,
        "Base point. Press Enter for automatic. ( Copy=No  Rigid=No ):"
    );
    let tog_c = feed(s, &with_context(text(1, 3, "c"), &ctx)).unwrap();
    assert_eq!(
        (
            tog_c.transition,
            tog_c.message.as_str(),
            tog_c.prompt.as_str()
        ),
        (
            1,
            "Copy=Yes",
            "Base point. Press Enter for automatic. ( Copy=Yes  Rigid=No ):"
        )
    );
    let tog_c_off = feed(s, &with_context(text(2, 3, "Copy=No"), &ctx)).unwrap();
    assert_eq!(tog_c_off.message, "Copy=No");
    feed(s, &with_context(text(3, 3, "1,2,0"), &ctx)).unwrap();
    // First reference point enters "Second reference point" step.
    let second = feed(s, &with_context(text(4, 3, "3,2,0"), &ctx)).unwrap();
    assert_eq!(
        (second.transition, second.prompt.as_str()),
        (1, "Second reference point ( Copy=No  Rigid=No  SubCrv ):")
    );
    // Toggling Copy and Rigid at the added Second reference point step matches Python.
    let at_second_c = feed(s, &with_context(text(5, 3, "Copy"), &ctx)).unwrap();
    assert_eq!(
        (
            at_second_c.transition,
            at_second_c.message.as_str(),
            at_second_c.prompt.as_str()
        ),
        (
            1,
            "Copy=Yes",
            "Second reference point ( Copy=Yes  Rigid=No  SubCrv ):"
        )
    );
    let at_second_r = feed(s, &with_context(text(6, 3, "r"), &ctx)).unwrap();
    assert_eq!(
        (
            at_second_r.transition,
            at_second_r.message.as_str(),
            at_second_r.prompt.as_str()
        ),
        (
            1,
            "Rigid=Yes",
            "Second reference point ( Copy=Yes  Rigid=Yes  SubCrv ):"
        )
    );
    let at_second_s = feed(s, &with_context(text(7, 3, "s"), &ctx)).unwrap();
    assert_eq!(
        (at_second_s.transition, at_second_s.message.as_str()),
        (1, "Scale: the SubCrv option is not implemented yet")
    );
    // New size "5" -> factor 5/2 = 2.5, with Copy=Yes + Rigid=Yes -> effect 14, same matrix!
    let eff = feed(s, &with_context(text(8, 3, "5"), &ctx)).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 14));
    assert_eq!(
        effect_points(s, eff.request, eff.effect).unwrap(),
        scale_matrix
    );
    nc_session_destroy(s);

    // 5. Enter (and blank text) at Scale's factor prompt uses default factor 1.0 natively (identity matrix).
    let identity = [
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, 0.0],
    ];
    for (use_enter, with_copy, want_kind) in
        [(true, false, 10), (false, false, 10), (true, true, 11)]
    {
        let (s, _) = create_command(11, 3, &ctx);
        let mut req = 1;
        if with_copy {
            feed(s, &with_context(text(req, 3, "Copy"), &ctx)).unwrap();
            req += 1;
        }
        feed(s, &with_context(text(req, 3, "1,2,0"), &ctx)).unwrap();
        req += 1;
        let inp = if use_enter {
            with_context(input(req, 3, INPUT_ENTER), &ctx)
        } else {
            with_context(text(req, 3, "   "), &ctx)
        };
        let eff = feed(s, &inp).unwrap();
        assert_eq!((eff.transition, eff.effect_kind), (2, want_kind));
        assert_eq!(effect_points(s, eff.request, eff.effect).unwrap(), identity);
        nc_session_destroy(s);
    }

    // 6. Enter at Scale's Second reference point still cancels.
    let (s, _) = create_command(11, 3, &ctx);
    feed(s, &with_context(text(1, 3, "1,2,0"), &ctx)).unwrap();
    feed(s, &with_context(text(2, 3, "3,2,0"), &ctx)).unwrap();
    let cancel = feed(s, &with_context(input(3, 3, INPUT_ENTER), &ctx)).unwrap();
    assert_eq!(
        (cancel.transition, cancel.message.as_str()),
        (4, "Scale cancelled")
    );
    nc_session_destroy(s);
}

// ------------------------------------------------------------------ Circle (#220)
// MEASURED in the Blender host (2026-12-04, commands.py CircleCmd through app_state): the
// prompts below are Python's without the host's sticky "<r>" default, which the host owns
// (it shows it and feeds it as typed text on Enter, as Scale's factor default).
// MEASURED in the reference CAD application (#397): each step lists only its own options.
const CIRCLE_CENTER_OPTIONS: &str =
    "( Deformable=No  Vertical  2Point  3Point  Tangent  AroundCurve  FitPoints ):";
const CIRCLE_RADIUS_OPTIONS: &str = "( Radius/Diameter=Radius  Orientation  Circumference  Area ):";

fn circle_prompt(base: &str) -> String {
    let options = if base.starts_with("Center") {
        CIRCLE_CENTER_OPTIONS
    } else {
        CIRCLE_RADIUS_OPTIONS
    };
    format!("{base} {options}")
}

fn circle(revision: u64) -> SessionHandle {
    let (s, first) = create_command(13, revision, ptr::null());
    assert_eq!(
        (first.transition, first.prompt),
        (1, circle_prompt("Center of circle"))
    );
    s
}

// The CPlane MEASURED above: origin (1, -2, 0.5), x (0.6, 0.8, 0), y (0, 0, 1).
fn tilted() -> ContextRecord {
    ContextRecord {
        origin: [1.0, -2.0, 0.5],
        xaxis: [0.6, 0.8, 0.0],
        yaxis: [0.0, 0.0, 1.0],
        zaxis: [0.8, -0.6, 0.0],
        ..front("Millimeters", &[])
    }
}

#[test]
fn circle_creates_one_exact_circle_through_an_acknowledged_effect() {
    let s = circle(6);
    let centre = feed(s, &text(1, 6, "w1,2,3")).unwrap();
    assert_eq!(
        (centre.transition, centre.prompt, centre.message.as_str()),
        (1, circle_prompt("Radius"), "")
    );
    let pending = feed(s, &text(2, 6, "5")).unwrap();
    assert_eq!(
        (
            pending.transition,
            pending.effect_kind,
            pending.effect_revision
        ),
        (2, 12, 6),
        "NC_EFFECT_CREATE_CIRCLE at the bound revision"
    );
    assert_eq!(
        pending.point,
        [1.0, 2.0, 3.0],
        "the reply point is the centre"
    );
    assert_eq!(
        pending.message, "",
        "nothing claims creation before the host acknowledges"
    );
    let world = [
        [1.0, 2.0, 3.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [5.0, 0.0, 0.0],
    ];
    assert_eq!(effect_points(s, 2, pending.effect).unwrap(), world);
    let c = claim(s, 2, pending.effect, 6).unwrap();
    assert_eq!(
        (c.effect_kind, c.effect_revision, c.point),
        (12, 6, [1.0, 2.0, 3.0])
    );
    assert_eq!(
        effect_points(s, 2, pending.effect).unwrap(),
        world,
        "readable while claimed"
    );
    assert_eq!(
        resolve(
            s,
            &outcome(2, pending.effect, 6, OUTCOME_APPLIED, "Circle1")
        )
        .unwrap_err(),
        MALFORMED,
        "a created circle must advance the revision"
    );
    assert_eq!(
        resolve(s, &outcome(2, pending.effect, 7, OUTCOME_APPLIED, "")).unwrap_err(),
        MALFORMED,
        "a created circle needs its display name"
    );
    let done = resolve(
        s,
        &outcome(2, pending.effect, 7, OUTCOME_APPLIED, "Circle1"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Circle1 (r=5)")
    );
    assert_eq!(effect_points(s, 2, pending.effect).err(), Some(DUPLICATE));
    assert_eq!(feed(s, &text(3, 7, "1")).err(), Some(CLOSED));
    nc_session_destroy(s);
    // A FAILED outcome publishes nothing and reports the reason.
    let s = circle(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let e = feed(s, &text(2, 0, "2.5")).unwrap();
    let failed = resolve(s, &outcome(2, e.effect, 0, OUTCOME_FAILED, "boom")).unwrap();
    assert_eq!(
        (failed.transition, failed.message.as_str()),
        (5, "Error: boom")
    );
    nc_session_destroy(s);
}

#[test]
fn circle_radius_is_typed_picked_or_relative_and_formats_like_python() {
    // (lines, radius, message) -- MEASURED: "w3,4,0" and "r3,4,0" from 0,0,0 are r=5.
    for (radius_input, radius, label) in [
        (text(2, 0, "w3,4,0"), 5.0, "Created Circle3 (r=5)"),
        (text(2, 0, "r3,4,0"), 5.0, "Created Circle3 (r=5)"),
        (point(2, 0, [0.0, 0.0, 2.0]), 2.0, "Created Circle3 (r=2)"),
        // "2" is the radius at a distance step, never a prefix of 2Point (MEASURED).
        (text(2, 0, "2"), 2.0, "Created Circle3 (r=2)"),
        (text(2, 0, "0.1"), 0.1, "Created Circle3 (r=0.1)"),
        (
            text(2, 0, "1234567.25"),
            1234567.25,
            "Created Circle3 (r=1.23457e+06)",
        ),
    ] {
        let s = circle(0);
        feed(s, &point(1, 0, [0.0; 3])).unwrap();
        let e = feed(s, &radius_input).unwrap();
        assert_eq!((e.transition, e.effect_kind), (2, 12));
        assert_eq!(
            effect_points(s, 2, e.effect).unwrap()[3],
            [radius, 0.0, 0.0]
        );
        let done = resolve(s, &outcome(2, e.effect, 1, OUTCOME_APPLIED, "Circle3")).unwrap();
        assert_eq!(done.message, label);
        nc_session_destroy(s);
    }
}

#[test]
fn circle_lies_in_the_cplane_of_the_radius_input() {
    // MEASURED: on the tilted CPlane "3,4" then 2.5 makes a circle centred at
    // (2.8, 0.4, 4.5) whose seam (cv0) is (4.3, 2.4, 4.5): the frame is the CPlane's.
    let ctx = tilted();
    let s = circle(0);
    feed(s, &with_context(text(1, 0, "3,4"), &ctx)).unwrap();
    let e = feed(s, &with_context(text(2, 0, "2.5"), &ctx)).unwrap();
    let got = effect_points(s, 2, e.effect).unwrap();
    let centre = [1.0 + 3.0 * 0.6, -2.0 + 3.0 * 0.8, 0.5 + 4.0];
    for k in 0..3 {
        assert!((got[0][k] - centre[k]).abs() < 1e-15, "{got:?}");
    }
    assert_eq!(
        &got[1..],
        &[[0.6, 0.8, 0.0], [0.0, 0.0, 1.0], [2.5, 0.0, 0.0]]
    );
    nc_session_destroy(s);
    // Python reads `_active_cplane(ctx)` when the radius ARRIVES: a centre typed on Top and
    // a radius given on the tilted plane uses the tilted frame, and vice versa.
    let top = top(&[]);
    let s = circle(0);
    feed(s, &with_context(text(1, 0, "0,0,0"), &ctx)).unwrap();
    let e = feed(s, &with_context(text(2, 0, "1"), &top)).unwrap();
    assert_eq!(
        &effect_points(s, 2, e.effect).unwrap()[1..3],
        &[[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
    );
    nc_session_destroy(s);
}

#[test]
fn circle_invalid_radius_retries_or_ends_like_python_and_enter_escape_cancel() {
    // A typo re-prompts with the parser's message (MEASURED).
    let s = circle(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let typo = feed(s, &text(2, 0, "abc")).unwrap();
    assert_eq!(
        (typo.transition, typo.message.as_str(), typo.prompt),
        (
            1,
            "'abc' is not a number (unknown name: abc)",
            circle_prompt("Radius")
        )
    );
    let huge = feed(s, &text(3, 0, "1e400")).unwrap();
    assert_eq!(
        (huge.transition, huge.message.as_str()),
        (1, "coordinate number outside finite range")
    );
    let e = feed(s, &text(4, 0, "3")).unwrap();
    assert_eq!(effect_points(s, 4, e.effect).unwrap()[3], [3.0, 0.0, 0.0]);
    nc_session_destroy(s);
    // A non-positive radius ENDS the command with Python's message, creating nothing.
    for (request, typed) in [(2, "-2"), (2, "0")] {
        let s = circle(0);
        feed(s, &text(1, 0, "0,0,0")).unwrap();
        let r = feed(s, &text(request, 0, typed)).unwrap();
        assert_eq!(
            (r.transition, r.effect, r.message.as_str()),
            (4, 0, "Radius must be positive")
        );
        assert_eq!(feed(s, &text(3, 0, "1")).err(), Some(CLOSED));
        nc_session_destroy(s);
    }
    // A pick at the centre is a zero radius too.
    let s = circle(0);
    feed(s, &point(1, 0, [1.0, 1.0, 1.0])).unwrap();
    let r = feed(s, &point(2, 0, [1.0, 1.0, 1.0])).unwrap();
    assert_eq!(
        (r.transition, r.message.as_str()),
        (4, "Radius must be positive")
    );
    nc_session_destroy(s);
    // Enter at either step and Esc cancel ("Circle cancelled", MEASURED). The host turns
    // Enter at the radius into its sticky default before it reaches the session.
    for (prefix, last) in [
        (false, input(1, 0, INPUT_ENTER)),
        (false, text(1, 0, "  ")),
        (true, input(2, 0, INPUT_ENTER)),
        (true, input(2, 0, INPUT_CANCEL)),
        (false, input(1, 0, INPUT_CANCEL)),
    ] {
        let s = circle(0);
        if prefix {
            feed(s, &text(1, 0, "0,0,0")).unwrap();
        }
        let done = feed(s, &last).unwrap();
        assert_eq!(
            (done.transition, done.effect, done.message.as_str()),
            (4, 0, "Circle cancelled")
        );
        nc_session_destroy(s);
    }
    // At the centre a typo and a bare number re-prompt (MEASURED).
    let s = circle(0);
    let typo = feed(s, &text(1, 0, "x")).unwrap();
    assert_eq!(typo.message, "'x' is not a number (unknown name: x)");
    let bare = feed(s, &text(2, 0, "2")).unwrap();
    assert!(bare
        .message
        .starts_with("a bare number is a distance constraint"));
    assert_eq!(bare.prompt, circle_prompt("Center of circle"));
    nc_session_destroy(s);
}

#[test]
fn circle_refuses_a_circle_that_is_not_finite() {
    // OURS: a radius that overflows (a pick 2e308 from the centre) creates nothing.
    let s = circle(0);
    feed(s, &text(1, 0, "-1e308,0,0")).unwrap();
    let r = feed(s, &point(2, 0, [1e308, 0.0, 0.0])).unwrap();
    assert_eq!(
        (r.transition, r.effect, r.message.as_str()),
        (4, 0, "Circle: the circle is not finite")
    );
    nc_session_destroy(s);
}

/// Abbreviations that are NOT offered at a step because they only abbreviate an option the step
/// does not list (MEASURED by feeding each; the options' full names still reach the host at
/// both steps).
fn offered_at_step(typed: &str, at_radius: bool) -> bool {
    let hidden_abbreviations: &[&str] = if at_radius { &["d", "f", "t"] } else { &[] };
    !hidden_abbreviations.contains(&typed)
}

#[test]
fn circle_options_the_host_performs_are_unsupported_and_change_nothing() {
    // The options still left to the host compatibility path (Deformable, AroundCurve,
    // FitPoints, Tangent) return UNSUPPORTED and leave the session untouched: the same
    // request id is accepted again.
    for typed in [
        "Deformable",
        "d",
        "Deformable=Yes",
        "AroundCurve",
        "FitPoints",
        "f",
        "Tangent",
        "t",
    ] {
        for at_radius in [false, true] {
            let s = circle(0);
            let mut request = 1;
            if at_radius {
                feed(s, &text(request, 0, "0,0,0")).unwrap();
                request += 1;
            }
            // #397: an abbreviation of an option the step does not list is not offered there
            // (the full name of a hidden option still reaches the host, as before).
            if !offered_at_step(typed, at_radius) {
                let r = feed(s, &text(request, 0, typed))
                    .unwrap_or_else(|e| panic!("{typed} (radius step: {at_radius}) -> {e}"));
                // Answered natively as ordinary input (an invalid number or point), never as
                // an option, and the step does not advance.
                assert!(
                    r.message.contains("is not a number") || r.message.contains("prefix"),
                    "{typed} (radius step: {at_radius}): {}",
                    r.message
                );
                assert_eq!(r.transition, 1, "{typed} (radius step: {at_radius})");
                nc_session_destroy(s);
                continue;
            }
            assert_eq!(
                feed(s, &text(request, 0, typed)).err(),
                Some(UNSUPPORTED),
                "{typed} (radius step: {at_radius})"
            );
            let next = feed(s, &text(request, 0, if at_radius { "4" } else { "0,0,0" })).unwrap();
            assert_eq!(
                next.transition,
                if at_radius { 2 } else { 1 },
                "{typed}: nothing changed"
            );
            if !at_radius {
                assert_eq!(next.prompt, circle_prompt("Radius"), "{typed}");
            }
            nc_session_destroy(s);
        }
    }
    // At step 0, "a" abbreviates AroundCurve (hosted -> UNSUPPORTED); at step 1, "a"
    // abbreviates Area (native -> opens the Area: value sub-prompt).
    let s = circle(0);
    assert_eq!(feed(s, &text(1, 0, "a")).err(), Some(UNSUPPORTED));
    nc_session_destroy(s);
    let s = circle(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let r = feed(s, &text(2, 0, "a")).unwrap();
    assert_eq!((r.transition, r.prompt.as_str()), (1, "Area:"));
    nc_session_destroy(s);
}

#[test]
fn circle_diameter_mode_and_bare_words_halve_the_value() {
    // Bare "diameter" after centre switches step 1 to "Diameter" and halves the typed value.
    let s = circle(0);
    feed(s, &text(1, 0, "w1,2,3")).unwrap();
    let r = feed(s, &text(2, 0, " Diameter ")).unwrap();
    assert_eq!(
        r.message,
        "Circle: Radius/Diameter set -- the size step now accepts a diameter value."
    );
    assert!(r.prompt.starts_with("Diameter ("), "{}", r.prompt);
    assert!(
        r.prompt.contains("Radius/Diameter=Diameter"),
        "{}",
        r.prompt
    );
    let e = feed(s, &text(3, 0, "10")).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 12));
    assert_eq!(effect_points(s, 3, e.effect).unwrap()[3], [5.0, 0.0, 0.0]);
    let done = resolve(s, &outcome(3, e.effect, 1, OUTCOME_APPLIED, "Circle1")).unwrap();
    assert_eq!(done.message, "Created Circle1 (r=5)");
    nc_session_destroy(s);

    // Sub-prompt via "r" -> "d", then bare "radius" toggles back to the narrowed Radius prompt.
    let s = circle(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let sub = feed(s, &text(2, 0, "r")).unwrap();
    assert_eq!(sub.prompt, "Radius/Diameter <Radius> ( Radius  Diameter ):");
    let set = feed(s, &text(3, 0, "d")).unwrap();
    assert_eq!(
        set.message,
        "Circle: Radius/Diameter set -- the size step now accepts a diameter value."
    );
    let back = feed(s, &text(4, 0, "RADIUS")).unwrap();
    assert_eq!(
        back.message,
        "Circle: Radius/Diameter set -- the size step now accepts a radius value."
    );
    assert_eq!(back.prompt, circle_prompt("Radius"));
    let e = feed(s, &text(5, 0, "4")).unwrap();
    assert_eq!(effect_points(s, 5, e.effect).unwrap()[3], [4.0, 0.0, 0.0]);
    nc_session_destroy(s);

    // Inline Radius/Diameter=Diameter and non-positive diameter refusal.
    let s = circle(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    feed(s, &text(2, 0, "Radius/Diameter=Diameter")).unwrap();
    let bad = feed(s, &text(3, 0, "-4")).unwrap();
    assert_eq!(
        (bad.transition, bad.message.as_str()),
        (4, "Radius must be positive")
    );
    nc_session_destroy(s);
}

#[test]
fn circle_circumference_and_area_run_after_centre_and_park_before_centre() {
    // Inline Circumference after centre executes immediately.
    let s = circle(0);
    feed(s, &text(1, 0, "w1,0,0")).unwrap();
    let c_val = 2.0 * std::f64::consts::PI * 3.0;
    let e = feed(s, &text(2, 0, &format!("Circumference={c_val:.17}"))).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 12));
    let pts = effect_points(s, 2, e.effect).unwrap();
    assert_eq!(pts[0], [1.0, 0.0, 0.0]);
    assert!((pts[3][0] - 3.0).abs() < 1e-12, "{pts:?}");
    let done = resolve(s, &outcome(2, e.effect, 1, OUTCOME_APPLIED, "Circle1")).unwrap();
    assert_eq!(done.message, "Created Circle1 (r=3)");
    nc_session_destroy(s);

    // Sub-prompt "c" -> value after centre.
    let s = circle(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let sub = feed(s, &text(2, 0, "c")).unwrap();
    assert_eq!(sub.prompt, "Circumference:");
    let e = feed(s, &text(3, 0, &format!("{c_val:.17}"))).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 12));
    assert!((effect_points(s, 3, e.effect).unwrap()[3][0] - 3.0).abs() < 1e-12);
    nc_session_destroy(s);

    // Parked Area BEFORE centre: noted, then executes immediately when centre is picked.
    let s = circle(0);
    let area_val = std::f64::consts::PI * 4.0; // r = 2
    let parked = feed(s, &text(1, 0, &format!("Area={area_val:.17}"))).unwrap();
    assert_eq!(parked.transition, 1);
    assert!(
        parked.message.starts_with("Circle: Area=")
            && parked.message.ends_with(" noted -- now pick the centre."),
        "{}",
        parked.message
    );
    let e = feed(s, &text(2, 0, "w2,3,4")).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 12));
    let pts = effect_points(s, 2, e.effect).unwrap();
    assert_eq!(pts[0], [2.0, 3.0, 4.0]);
    assert!((pts[3][0] - 2.0).abs() < 1e-12, "{pts:?}");
    nc_session_destroy(s);
}

#[test]
fn circle_two_point_builds_exact_diameter_circle_and_refuses_coincident_or_late() {
    let s = circle(0);
    let mode = feed(s, &text(1, 0, "2p")).unwrap();
    assert_eq!(mode.message, "Circle: 2Point mode");
    assert!(
        mode.prompt.starts_with("Start of diameter ("),
        "{}",
        mode.prompt
    );
    let p1 = feed(s, &text(2, 0, "w0,0,0")).unwrap();
    assert!(p1.prompt.starts_with("End of diameter ("), "{}", p1.prompt);
    // Size option refused in 2Point mode.
    let no_size = feed(s, &text(3, 0, "Area=10")).unwrap();
    assert_eq!(
        no_size.message,
        "Circle: Area sets the size of a centre-and-radius circle; in 2Point mode the points fix the size"
    );
    let e = feed(s, &text(4, 0, "w6,0,0")).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 12));
    let pts = effect_points(s, 4, e.effect).unwrap();
    assert_eq!(pts[0], [3.0, 0.0, 0.0]);
    assert_eq!(pts[3], [3.0, 0.0, 0.0]);
    let done = resolve(s, &outcome(4, e.effect, 1, OUTCOME_APPLIED, "Circle1")).unwrap();
    assert_eq!(done.message, "Created Circle1 (r=3)");
    nc_session_destroy(s);

    // Coincident endpoints refuse.
    let s = circle(0);
    feed(s, &text(1, 0, "2Point")).unwrap();
    feed(s, &text(2, 0, "w1,1,1")).unwrap();
    let bad = feed(s, &text(3, 0, "w1,1,1")).unwrap();
    assert_eq!(
        (bad.transition, bad.message.as_str()),
        (4, "Circle: the two ends of the diameter are the same point")
    );
    nc_session_destroy(s);

    // Choosing 2Point after the first point is refused.
    let s = circle(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let late = feed(s, &text(2, 0, "2Point")).unwrap();
    assert_eq!(
        (late.transition, late.message.as_str()),
        (1, "Circle: 2Point is chosen before the first point")
    );
    nc_session_destroy(s);
}

#[test]
fn circle_three_point_builds_exact_circumcircle_and_refuses_collinear_or_late() {
    let s = circle(0);
    let mode = feed(s, &text(1, 0, "3P")).unwrap();
    assert_eq!(mode.message, "Circle: 3Point mode");
    assert!(mode.prompt.starts_with("First point ("), "{}", mode.prompt);
    let p1 = feed(s, &text(2, 0, "w3,0,5")).unwrap();
    assert!(p1.prompt.starts_with("Second point ("), "{}", p1.prompt);
    let p2 = feed(s, &text(3, 0, "w0,3,5")).unwrap();
    assert!(p2.prompt.starts_with("Third point ("), "{}", p2.prompt);
    let e = feed(s, &text(4, 0, "w-3,0,5")).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 12));
    let pts = effect_points(s, 4, e.effect).unwrap();
    for k in 0..3 {
        assert!((pts[0][k] - [0.0, 0.0, 5.0][k]).abs() < 1e-12, "{pts:?}");
    }
    assert!((pts[3][0] - 3.0).abs() < 1e-12, "{pts:?}");
    // Frame x/y must be orthonormal and lie in z = 5.
    assert!(
        pts[1][2].abs() < 1e-12 && pts[2][2].abs() < 1e-12,
        "{pts:?}"
    );
    let done = resolve(s, &outcome(4, e.effect, 1, OUTCOME_APPLIED, "Circle1")).unwrap();
    assert_eq!(done.message, "Created Circle1 (r=3)");
    nc_session_destroy(s);

    // Collinear points refuse.
    let s = circle(0);
    feed(s, &text(1, 0, "3Point")).unwrap();
    feed(s, &text(2, 0, "w0,0,0")).unwrap();
    feed(s, &text(3, 0, "w1,1,0")).unwrap();
    let bad = feed(s, &text(4, 0, "w2,2,0")).unwrap();
    assert_eq!(
        (bad.transition, bad.message.as_str()),
        (
            4,
            "Circle: the three points are in a line, so no circle passes through them"
        )
    );
    nc_session_destroy(s);

    // 3Point after first point is refused.
    let s = circle(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let late = feed(s, &text(2, 0, "3Point")).unwrap();
    assert_eq!(
        (late.transition, late.message.as_str()),
        (1, "Circle: 3Point is chosen before the first point")
    );
    nc_session_destroy(s);
}

#[test]
fn circle_vertical_mode_locks_radius_keeps_prompt_on_enter_and_builds_vertical_plane() {
    let s = circle(0);
    let mode = feed(s, &text(1, 0, "v")).unwrap();
    assert_eq!((mode.transition, mode.message.as_str()), (1, ""));
    let c = feed(s, &text(2, 0, "w1,2,0")).unwrap();
    assert_eq!((c.transition, c.prompt), (1, circle_prompt("Radius")));
    // Enter at step 1 keeps the prompt in Vertical mode.
    let keep = feed(s, &input(3, 0, INPUT_ENTER)).unwrap();
    assert_eq!((keep.transition, keep.message.as_str()), (1, ""));
    // Pick on the CPlane normal through the centre refuses and stays.
    let bad_dir = feed(s, &text(4, 0, "w1,2,5")).unwrap();
    assert_eq!(
        (bad_dir.transition, bad_dir.message.as_str()),
        (
            1,
            "Circle: pick away from the centre to set the circle's direction"
        )
    );
    // Typed number locks the radius and stays; then a pick sets only the direction.
    let locked = feed(s, &text(5, 0, "2.5")).unwrap();
    assert_eq!((locked.transition, locked.message.as_str()), (1, ""));
    let e = feed(s, &text(6, 0, "w1,10,0")).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 12));
    let pts = effect_points(s, 6, e.effect).unwrap();
    assert_eq!(pts[0], [1.0, 2.0, 0.0]);
    assert_eq!(pts[1], [0.0, 1.0, 0.0], "x axis along pick direction +Y");
    assert_eq!(pts[2], [0.0, 0.0, 1.0], "y axis along CPlane normal +Z");
    assert_eq!(pts[3], [2.5, 0.0, 0.0], "locked radius preserved");
    let done = resolve(s, &outcome(6, e.effect, 1, OUTCOME_APPLIED, "Circle1")).unwrap();
    assert_eq!(done.message, "Created Circle1 (vertical, r=2.5)");
    nc_session_destroy(s);

    // Vertical + Diameter halves the locked value; Orientation in Vertical mode is refused.
    let s = circle(0);
    feed(s, &text(1, 0, "Vertical")).unwrap();
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    let ori = feed(s, &text(3, 0, "Orientation")).unwrap();
    assert_eq!(
        ori.message,
        "Circle: Orientation is only available at the Radius prompt after picking the center"
    );
    feed(s, &text(4, 0, "Diameter")).unwrap();
    feed(s, &text(5, 0, "6")).unwrap();
    let e = feed(s, &text(6, 0, "w10,0,0")).unwrap();
    assert_eq!(effect_points(s, 6, e.effect).unwrap()[3], [3.0, 0.0, 0.0]);
    let done = resolve(s, &outcome(6, e.effect, 1, OUTCOME_APPLIED, "Circle2")).unwrap();
    assert_eq!(done.message, "Created Circle2 (vertical, r=3)");
    nc_session_destroy(s);
}

#[test]
fn circle_prompts_list_only_their_own_step_options() {
    // MEASURED in the reference CAD application (#397).
    let (s, first) = create_command(13, 0, ptr::null());
    assert_eq!(
        first.prompt,
        "Center of circle ( Deformable=No  Vertical  2Point  3Point  Tangent  AroundCurve  FitPoints ):"
    );
    let r = feed(s, &text(1, 0, "0,0,0")).unwrap();
    assert_eq!(
        r.prompt,
        "Radius ( Radius/Diameter=Radius  Orientation  Circumference  Area ):"
    );
    nc_session_destroy(s);
}

#[test]
fn circle_orientation_abbreviation_is_not_offered_at_the_centre_but_the_name_is_refused() {
    let s = circle(0);
    let r = feed(s, &text(1, 0, "ori")).unwrap();
    assert_eq!(r.message, "'ori' is not a number (unknown name: ori)");
    assert_eq!(r.prompt, circle_prompt("Center of circle"));
    let r = feed(s, &text(2, 0, "ORIENTATION")).unwrap();
    assert_eq!(
        r.message,
        "Circle: Orientation is chosen at the Radius prompt (pick the center first)"
    );
    assert_eq!(
        (r.transition, r.prompt),
        (1, circle_prompt("Center of circle"))
    );
    nc_session_destroy(s);
}

#[test]
fn circle_unknown_option_token_still_reports_invalid_number_natively() {
    // AroundCurve and FitPoints hand off via CIRCLE_HOST_OPTIONS (verified above).
    // Unknown tokens like "di" stay in native/command_core as an invalid number.
    // Orientation belongs at the Radius prompt: before the center it refuses natively
    // matching Python's CircleCmd.on_mode; after picking the center it hands off to
    // the host (UNSUPPORTED) without mutating session state.
    let s = circle(0);
    let r = feed(s, &text(1, 0, "di")).unwrap();
    assert_eq!(r.message, "'di' is not a number (unknown name: di)");
    assert_eq!(r.transition, 1);
    assert_eq!(r.prompt, circle_prompt("Center of circle"));
    let r = feed(s, &text(2, 0, "Orientation")).unwrap();
    assert_eq!(
        (r.transition, r.message.as_str(), r.prompt),
        (
            1,
            "Circle: Orientation is chosen at the Radius prompt (pick the center first)",
            circle_prompt("Center of circle")
        )
    );
    feed(s, &text(3, 0, "0,0,0")).unwrap();
    for typed in ["Orientation", "ori"] {
        assert_eq!(
            feed(s, &text(4, 0, typed)).err(),
            Some(UNSUPPORTED),
            "{typed} at radius step hands off to host"
        );
    }
    // Hand-off changed nothing: the same request id still completes natively.
    let done = feed(s, &text(4, 0, "4")).unwrap();
    assert_eq!(done.transition, 2);
    nc_session_destroy(s);
}

// ---------------------------------------------------------------------------
// #229: ExtrudeCrv native session: steps, axis, distance, remembered default, effects, refusals
// ---------------------------------------------------------------------------

use narwhal_command_core::extrude::{
    EXTRUDE_BOTH_SIDES, EXTRUDE_DELETE_INPUT, EXTRUDE_SOLID, EXTRUDE_SPLIT_AT_TANGENTS,
    EXTRUDE_TO_BOUNDARY,
};
use narwhal_command_core::extrude::{
    EXTRUDE_CMD_BOTH_SIDES, EXTRUDE_CMD_CLAMPED, EXTRUDE_CMD_DELETE_INPUT,
    EXTRUDE_CMD_KEEP_ORIGINAL, EXTRUDE_CMD_SOLID, EXTRUDE_CMD_SPLIT_HALVES,
};

/// The remembered distance is process state, so ExtrudeCrv tests run one at a time and this
/// holds the value they expect.
static REMEMBERED: std::sync::Mutex<f64> = std::sync::Mutex::new(0.0);

fn remembered() -> std::sync::MutexGuard<'static, f64> {
    REMEMBERED.lock().unwrap_or_else(|e| e.into_inner())
}

const CURVES: &str = "Select curves to Extrude";

fn extrude_prompt(step: &str, flags: u32) -> String {
    let yn = |bit| if flags & bit != 0 { "Yes" } else { "No" };
    format!(
        "{step} ( Output=Surface  Direction  BothSides={}  Solid={}  DeleteInput={}  ToBoundary  SplitAtTangents={}  SetBasePoint ):",
        yn(EXTRUDE_BOTH_SIDES),
        yn(EXTRUDE_SOLID),
        yn(EXTRUDE_DELETE_INPUT),
        yn(EXTRUDE_SPLIT_AT_TANGENTS),
    )
}

fn distance_prompt(default: f64, flags: u32) -> String {
    extrude_prompt(&format!("Extrusion distance <{default}>"), flags)
}

struct Extrude {
    rec: ExtrudeStateRecord,
    names: String,
    points: Vec<[f64; 3]>,
}

fn extrude_record(names: &mut [u8], points: &mut [[f64; 3]]) -> ExtrudeStateRecord {
    ExtrudeStateRecord {
        version: ABI_VERSION,
        size: size_of::<ExtrudeStateRecord>() as u32,
        step_index: u32::MAX,
        step_count: u32::MAX,
        pending_option: u32::MAX,
        flags: u32::MAX,
        direction_index: u32::MAX,
        base_index: u32::MAX,
        name_count: u32::MAX,
        point_count: u32::MAX,
        reserved: [0; 2],
        default_distance: f64::NAN,
        names: names.as_mut_ptr(),
        names_capacity: names.len(),
        names_len: usize::MAX,
        points: points.as_mut_ptr(),
        points_capacity: points.len(),
    }
}

fn extrude_state(s: SessionHandle) -> Result<Extrude, i32> {
    let (mut names, mut points) = (vec![0u8; 64], vec![[f64::NAN; 3]; 8]);
    let mut rec = extrude_record(&mut names, &mut points);
    match unsafe { nc_session_extrude_state(s, &mut rec) } {
        OK => {
            names.truncate(rec.names_len);
            points.truncate(rec.point_count as usize);
            Ok(Extrude {
                rec,
                names: String::from_utf8(names).unwrap(),
                points,
            })
        }
        status => Err(status),
    }
}

/// A session with the curve "Prof" chosen and its frame answered: start `start`, normal `normal`.
fn extrude_on(start: [f64; 3], normal: &str) -> SessionHandle {
    let (s, _) = create_command(18, 0, ptr::null());
    feed(s, &text(1, 0, "Prof")).unwrap();
    let framed = feed(s, &curve_point(2, start, normal)).unwrap();
    assert_eq!((framed.transition, framed.message.as_str()), (1, ""));
    s
}

/// Feeds `lines` from request 3 and returns the last reply.
fn extrude_lines(s: SessionHandle, lines: &[&str]) -> Seen {
    let mut last = None;
    for (i, line) in lines.iter().enumerate() {
        last = Some(feed(s, &text(3 + i as u64, 0, line)).unwrap());
    }
    last.unwrap()
}

#[test]
fn extrude_crv_typed_single_profile_and_scalar_distance_creates_acknowledged_effect() {
    let mut default = remembered();
    let (s, first) = create_command(18, 10, ptr::null());
    assert_eq!(first.transition, 1);
    assert_eq!(first.prompt, extrude_prompt(CURVES, EXTRUDE_SOLID));
    // A single typed profile name advances immediately (no extra Enter).
    let step1 = feed(s, &text(1, 10, "Prof")).unwrap();
    assert_eq!(
        (step1.transition, step1.message.as_str(), step1.prompt),
        (1, "", distance_prompt(*default, EXTRUDE_SOLID))
    );
    let eff = feed(s, &text(2, 10, "5")).unwrap();
    assert_eq!(
        (eff.transition, eff.effect_kind, eff.effect_revision),
        (2, 19, 10)
    );
    assert_eq!(eff.point, [5.0, 2.0, 0.0]);
    assert_eq!(effect_names(s, 2, eff.effect).unwrap(), vec!["Prof"]);
    assert_eq!(
        effect_points(s, 2, eff.effect).unwrap(),
        [[5.0, 2.0, 0.0], [0.0, 0.0, 1.0]]
    );
    // Claim works once, second claim is DUPLICATE.
    let claimed = claim(s, 2, eff.effect, 10).unwrap();
    assert_eq!((claimed.effect_kind, claimed.effect_revision), (19, 10));
    assert_eq!(claim(s, 2, eff.effect, 10).err(), Some(DUPLICATE));
    // APPLIED without advancing the revision, or without every name, is refused.
    for (revision, names) in [(10, "Extrusion_1"), (11, ""), (11, "Extrusion_1, ")] {
        assert_eq!(
            resolve(s, &outcome(2, eff.effect, revision, OUTCOME_APPLIED, names)).err(),
            Some(MALFORMED)
        );
    }
    let done = resolve(
        s,
        &outcome(2, eff.effect, 11, OUTCOME_APPLIED, "Extrusion_1"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.revision, done.message.as_str()),
        (3, 11, "Created Extrusion_1 (h=5)")
    );
    *default = 5.0;
    nc_session_destroy(s);
}

#[test]
fn extrude_crv_preselection_multi_profile_and_options_work_natively() {
    let mut default = remembered();
    let names = ["Outer", "Hole", "Open"];
    let sel = refs(&names);
    let (s, first) = create_command(18, 3, &top(&sel));
    assert_eq!(first.prompt, distance_prompt(*default, EXTRUDE_SOLID));
    for (request, line, message) in [
        (1, "BothSides", "BothSides=Yes"),
        (2, "Solid=No", "Solid=No"),
        (3, "DeleteInput=Yes", "DeleteInput=Yes"),
        (4, "SplitAtTangents=Yes", "SplitAtTangents=Yes"),
        // Output=SubD resets to Surface and says so.
        (
            5,
            "Output=SubD",
            "ExtrudeCrv: Output=SubD is not implemented yet",
        ),
    ] {
        assert_eq!(feed(s, &text(request, 3, line)).unwrap().message, message);
    }
    let sub = feed(s, &text(6, 3, "Output")).unwrap();
    assert_eq!(sub.prompt, "Output <Surface> ( Surface  SubD ):");
    assert_eq!(extrude_state(s).unwrap().rec.pending_option, 1);
    let flags = EXTRUDE_BOTH_SIDES | EXTRUDE_DELETE_INPUT | EXTRUDE_SPLIT_AT_TANGENTS;
    let r = feed(s, &text(7, 3, "SubD")).unwrap();
    assert_eq!(r.message, "ExtrudeCrv: Output=SubD is not implemented yet");
    assert_eq!(r.prompt, distance_prompt(*default, flags));
    let st = extrude_state(s).unwrap();
    assert_eq!((st.rec.flags, st.rec.pending_option), (flags, 0));
    assert_eq!(
        (st.rec.name_count, st.names.as_str()),
        (3, "Outer\0Hole\0Open")
    );
    let eff = feed(s, &text(8, 3, "-2.5")).unwrap();
    assert_eq!(effect_names(s, 8, eff.effect).unwrap(), names);
    assert_eq!(
        effect_points(s, 8, eff.effect).unwrap()[0],
        [-2.5, f64::from(flags), 0.0]
    );
    let done = resolve(
        s,
        &outcome(
            8,
            eff.effect,
            4,
            OUTCOME_APPLIED,
            "Extrusion_1, Extrusion_2",
        ),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created 2 extrusions: Extrusion_1, Extrusion_2 (h=-2.5)")
    );
    *default = -2.5;
    nc_session_destroy(s);
    // Solid is remembered after a commit: the next ExtrudeCrv starts at Solid=No.
    let (s, first) = create_command(18, 4, &top(&sel));
    assert_eq!(first.prompt, distance_prompt(*default, 0));
    // Commit Solid=Yes again so the shared sticky store is back at its default.
    assert_eq!(
        feed(s, &text(1, 4, "Solid=Yes")).unwrap().message,
        "Solid=Yes"
    );
    let eff = feed(s, &text(2, 4, "-2.5")).unwrap();
    let done = resolve(
        s,
        &outcome(2, eff.effect, 5, OUTCOME_APPLIED, "Extrusion_3"),
    )
    .unwrap();
    assert_eq!(done.transition, 3, "{}", done.message);
    nc_session_destroy(s);
}

#[test]
fn extrude_crv_axis_is_the_plane_normal_facing_the_cplane_and_points_project_on_it() {
    let _lock = remembered();
    let tilted = [0.0, 0.6, 0.8];
    // (normal answered, line or pick, distance, direction); the curve starts at (1,2,3).
    for (normal, line, distance, direction) in [
        ("0,0.6,0.8", "4", 4.0, tilted),
        ("0,-0.6,-0.8", "4", 4.0, tilted), // a reversed winding still goes up
        ("-1,0,0", "4", 4.0, [-1.0, 0.0, 0.0]), // perpendicular: kept
        ("0,0,0", "4", 4.0, [0.0, 0.0, 1.0]), // no plane: the CPlane's z
        ("0,0,1", "1,2,10", 7.0, [0.0, 0.0, 1.0]),
        ("0,0,1", "9,9,1", -2.0, [0.0, 0.0, 1.0]), // signed, and sideways travel is ignored
    ] {
        let s = extrude_on([1.0, 2.0, 3.0], normal);
        let eff = extrude_lines(s, &[line]);
        assert_eq!(
            (eff.transition, eff.effect_kind),
            (2, 19),
            "{normal} {line}"
        );
        assert_eq!(
            effect_points(s, 3, eff.effect).unwrap(),
            [[distance, 2.0, 0.0], direction],
            "{normal} {line}"
        );
        nc_session_destroy(s);
    }
    // Nothing to build: a typed zero, or a pick level with the curve.
    for line in ["0", "7,7,3"] {
        let s = extrude_on([1.0, 2.0, 3.0], "0,0,1");
        let r = extrude_lines(s, &[line]);
        assert_eq!(
            (r.transition, r.message.as_str()),
            (4, "ExtrudeCrv: the extrusion distance must not be zero")
        );
        nc_session_destroy(s);
    }
    // The active CPlane at the distance input reads the typed point and orients the axis.
    let s = extrude_on([0.0, 0.0, 0.0], "0,1,0");
    let front_ctx = ContextRecord {
        origin: [0.0, 4.0, 0.0],
        ..front("Millimeters", &[])
    };
    let eff = feed(s, &with_context(text(3, 0, "3,5"), &front_ctx)).unwrap();
    assert_eq!(
        effect_points(s, 3, eff.effect).unwrap(),
        [[-4.0, 2.0, 0.0], [0.0, -1.0, 0.0]]
    );
    nc_session_destroy(s);
    // Without a reference curve a point measures nothing and is asked again; a number is sent.
    let (s, _) = create_command(18, 0, ptr::null());
    assert_eq!(
        feed(s, &curve_point(1, [0.0; 3], "0,0,1")).err(),
        Some(MALFORMED),
        "no curve chosen yet"
    );
    feed(s, &text(1, 0, "Missing")).unwrap();
    for input in [text(2, 0, "0,0,4"), point(3, 0, [0.0, 0.0, 4.0])] {
        let again = feed(s, &input).unwrap();
        assert_eq!(
            (again.transition, again.message.as_str()),
            (1, "there is no curve to extrude to that point")
        );
    }
    assert_eq!(feed(s, &text(4, 0, "2")).unwrap().transition, 2);
    nc_session_destroy(s);
}

#[test]
fn extrude_crv_typed_distance_goes_to_the_side_the_cursor_showed() {
    let _lock = remembered();
    for (line, cursor_z, distance) in [
        ("4", 9.0, 4.0),
        ("4", -9.0, -4.0),
        ("-4", -9.0, -4.0), // an explicit sign wins
        ("4", 3.0, 4.0),    // level with the curve: no side
    ] {
        let s = extrude_on([0.0, 0.0, 3.0], "0,0,1");
        let typed = InputRecord {
            kind: INPUT_TEXT_CURSOR,
            point: [5.0, 5.0, cursor_z],
            ..text(3, 0, line)
        };
        let eff = feed(s, &typed).unwrap();
        assert_eq!(eff.point[0], distance, "{line} at {cursor_z}");
        nc_session_destroy(s);
    }
}

#[test]
fn extrude_crv_direction_and_base_point_are_native_steps() {
    let mut default = remembered();
    let s = extrude_on([0.0, 0.0, 0.0], "0,0,1");
    let r = extrude_lines(s, &["Direction"]);
    assert_eq!(r.message, "ExtrudeCrv: pick the extrusion direction");
    assert_eq!(r.prompt, extrude_prompt("Base point for direction", 2));
    let r = feed(s, &text(4, 0, "SetBasePoint")).unwrap();
    assert_eq!(
        r.message,
        "ExtrudeCrv: finish picking Direction before SetBasePoint"
    );
    let r = feed(s, &point(5, 0, [1.0, 1.0, 0.0])).unwrap();
    assert_eq!(r.prompt, extrude_prompt("Second point for direction", 2));
    let st = extrude_state(s).unwrap();
    assert_eq!((st.rec.step_index, st.rec.step_count), (2, 4));
    assert_eq!((st.rec.direction_index, st.rec.base_index), (1, 0));
    assert_eq!(st.points, [[1.0, 1.0, 0.0]]);
    // A relative point is measured from the first one: the axis is +X.
    let r = feed(s, &text(6, 0, "r3,0,0")).unwrap();
    assert_eq!(r.prompt, distance_prompt(*default, 2));
    assert_eq!(
        feed(s, &text(7, 0, "Direction")).unwrap().message,
        "ExtrudeCrv: choose the curve first"
    );
    let r = feed(s, &text(8, 0, "SetBasePoint")).unwrap();
    assert_eq!(
        r.message,
        "ExtrudeCrv: pick the base point for extrusion distance"
    );
    assert_eq!(r.prompt, extrude_prompt("Extrusion base point", 2));
    assert_eq!(
        feed(s, &text(9, 0, "SetBasePoint")).unwrap().message,
        "ExtrudeCrv: pick the base point first"
    );
    feed(s, &text(10, 0, "2,0,0")).unwrap();
    let st = extrude_state(s).unwrap();
    assert_eq!((st.rec.direction_index, st.rec.base_index), (1, 3));
    assert_eq!((st.rec.step_index, st.points.len()), (4, 3));
    // x = 9 is 7 past the base point along +X.
    let eff = feed(s, &text(11, 0, "9,5,5")).unwrap();
    assert_eq!(
        effect_points(s, 11, eff.effect).unwrap(),
        [[7.0, 2.0, 0.0], [1.0, 0.0, 0.0]]
    );
    let done = resolve(s, &outcome(11, eff.effect, 1, OUTCOME_APPLIED, "E")).unwrap();
    assert_eq!(done.message, "Created E (h=7)");
    *default = 7.0;
    assert_eq!(extrude_state(s).err(), Some(CLOSED));
    nc_session_destroy(s);

    // Direction refuses while a base point is being asked; coincident points end the command.
    let s = extrude_on([0.0; 3], "0,0,1");
    let r = extrude_lines(s, &["SetBasePoint", "Direction"]);
    assert_eq!(
        r.message,
        "ExtrudeCrv: finish picking SetBasePoint before Direction"
    );
    nc_session_destroy(s);
    let s = extrude_on([0.0; 3], "0,0,1");
    let r = extrude_lines(s, &["Direction", "1,1,1", "1,1,1", "4"]);
    assert_eq!(
        (r.transition, r.message.as_str()),
        (4, "ExtrudeCrv: the two direction points coincide")
    );
    nc_session_destroy(s);
    // Every mode needs the curves first.
    for mode in [
        "Direction",
        "SetBasePoint",
        "ToBoundary",
        "_ToBoundary=_Yes",
    ] {
        let (s, _) = create_command(18, 0, ptr::null());
        let r = feed(s, &text(1, 0, mode)).unwrap();
        assert_eq!(
            (r.message.as_str(), r.prompt),
            (
                "ExtrudeCrv: choose the curve first",
                extrude_prompt(CURVES, 2)
            )
        );
        nc_session_destroy(s);
    }
}

#[test]
fn extrude_crv_to_boundary_names_the_boundary_and_keeps_the_remembered_distance() {
    let default = remembered();
    let boundary_prompt = extrude_prompt("Select boundary surface", 2);
    for (on, off) in [
        ("ToBoundary", "ToBoundary=No"),
        ("_ToBoundary=_Yes", "_ToBoundary=_No"),
    ] {
        let s = extrude_on([0.0; 3], "0,0,-1");
        let r = extrude_lines(s, &[on]);
        assert_eq!(r.message, "ExtrudeCrv: select a boundary surface");
        assert_eq!(r.prompt, boundary_prompt);
        assert_eq!(extrude_state(s).unwrap().rec.flags, 2 | EXTRUDE_TO_BOUNDARY);
        assert_eq!(
            feed(s, &text(4, 0, "SetBasePoint")).unwrap().message,
            "ExtrudeCrv: SetBasePoint does not apply in ToBoundary mode"
        );
        let r = feed(s, &text(5, 0, off)).unwrap();
        assert_eq!(r.message, "ExtrudeCrv: ToBoundary=No");
        assert_eq!(r.prompt, distance_prompt(*default, 2));
        feed(s, &text(6, 0, on)).unwrap();
        let eff = feed(s, &text(7, 0, "Wall")).unwrap();
        assert_eq!(effect_names(s, 7, eff.effect).unwrap(), ["Prof", "Wall"]);
        assert_eq!(
            effect_points(s, 7, eff.effect).unwrap(),
            [[0.0, 18.0, 0.0], [0.0, 0.0, 1.0]]
        );
        let done = resolve(s, &outcome(7, eff.effect, 1, OUTCOME_APPLIED, "E")).unwrap();
        assert_eq!(done.message, "Created E (ToBoundary)");
        nc_session_destroy(s);
    }
    // ToBoundary drops a base point still being asked, and keeps a picked Direction.
    let s = extrude_on([0.0; 3], "0,0,1");
    let r = extrude_lines(s, &["SetBasePoint", "ToBoundary"]);
    assert_eq!(r.prompt, boundary_prompt);
    let r = feed(s, &text(5, 0, "Direction")).unwrap();
    assert_eq!(r.prompt, extrude_prompt("Base point for direction", 2));
    feed(s, &text(6, 0, "0,0,0")).unwrap();
    let r = feed(s, &text(7, 0, "0,5,0")).unwrap();
    assert_eq!(r.prompt, boundary_prompt);
    let eff = feed(s, &text(8, 0, "Wall")).unwrap();
    // Solid, ToBoundary and the picked Direction, which the host never turns round.
    assert_eq!(
        effect_points(s, 8, eff.effect).unwrap(),
        [[0.0, 2.0 + 16.0 + 32.0, 0.0], [0.0, 1.0, 0.0]]
    );
    nc_session_destroy(s);
    let s = extrude_on([0.0; 3], "0,0,1");
    let r = extrude_lines(s, &["BothSides", "ToBoundary", "Wall"]);
    assert_eq!(
        (r.transition, r.message.as_str()),
        (
            4,
            "ExtrudeCrv: ToBoundary cannot be combined with BothSides"
        )
    );
    nc_session_destroy(s);
    let s = extrude_on([0.0; 3], "0,0,1");
    let r = extrude_lines(s, &["SplitAtTangents", "ToBoundary", "Wall"]);
    assert_eq!(
        (r.transition, r.message.as_str()),
        (
            4,
            "ExtrudeCrv: SplitAtTangents is not implemented yet with ToBoundary"
        )
    );
    nc_session_destroy(s);
    // The boundary runs did not change the default.
    let (s, _) = create_command(18, 0, ptr::null());
    assert_eq!(
        feed(s, &text(1, 0, "Prof")).unwrap().prompt,
        distance_prompt(*default, 2)
    );
    nc_session_destroy(s);
}

#[test]
fn extrude_crv_enter_takes_the_last_acknowledged_distance() {
    let mut default = remembered();
    // MEASURED (research_preview_14 P36): after a picked 2.9171 the next run shows <2.9171>.
    let s = extrude_on([0.0; 3], "0,0,1");
    let eff = extrude_lines(s, &["0,0,-2.9171"]);
    resolve(s, &outcome(3, eff.effect, 1, OUTCOME_APPLIED, "E")).unwrap();
    *default = -2.9171;
    nc_session_destroy(s);
    // Refused and cancelled runs do not change it, nor does a claimed one in flight.
    let s = extrude_on([0.0; 3], "0,0,1");
    let eff = extrude_lines(s, &["8"]);
    resolve(s, &outcome(3, eff.effect, 0, OUTCOME_FAILED, "no")).unwrap();
    nc_session_destroy(s);
    let s = extrude_on([0.0; 3], "0,0,1");
    assert_eq!(extrude_state(s).unwrap().rec.default_distance, -2.9171);
    // Enter inside an option's sub-prompt leaves the option, not the command.
    feed(s, &text(3, 0, "Output")).unwrap();
    let kept = feed(s, &input(4, 0, INPUT_ENTER)).unwrap();
    assert_eq!(kept.message, "Output unchanged");
    assert_eq!(kept.prompt, distance_prompt(-2.9171, 2));
    let eff = feed(s, &input(5, 0, INPUT_ENTER)).unwrap();
    assert_eq!((eff.transition, eff.point[0]), (2, -2.9171));
    nc_session_destroy(s);
    // A fresh process has no distance: Enter cancels.
    use narwhal_command_core::engine::{CommandId, Input, Session, Transition};
    let ctx = narwhal_command_core::protocol::Context::default();
    let (fresh, _) = Session::new(CommandId::ExtrudeCrv, 0, &ctx);
    let (fresh, reply) = fresh.feed(1, 0, Input::Text("Prof"), &ctx).unwrap();
    assert_eq!(reply.prompt, distance_prompt(0.0, 2));
    let (_, reply) = fresh.feed(2, 0, Input::Enter, &ctx).unwrap();
    assert_eq!(
        (reply.transition, reply.message.as_str()),
        (Transition::Cancelled, "ExtrudeCrv cancelled")
    );
}

#[test]
fn extrude_crv_refusals_stay_at_the_base_revision_and_state_is_validated() {
    let _lock = remembered();
    let (s, _) = create_command(18, 5, ptr::null());
    let empty = feed(s, &input(1, 5, INPUT_ENTER)).unwrap();
    assert_eq!(
        (empty.transition, empty.message.as_str()),
        (1, "Nothing selected")
    );
    let cancelled = feed(s, &input(2, 5, INPUT_CANCEL)).unwrap();
    assert_eq!(
        (cancelled.transition, cancelled.message.as_str()),
        (4, "ExtrudeCrv cancelled")
    );
    nc_session_destroy(s);

    let (s, _) = create_command(18, 5, ptr::null());
    feed(s, &text(1, 5, "Prof")).unwrap();
    // A non-finite distance is refused by the parser (re-prompts, no effect).
    let nf = feed(s, &text(2, 5, "1e309")).unwrap();
    assert_eq!(
        (nf.transition, nf.message.as_str()),
        (1, "coordinate number outside finite range")
    );
    let eff = feed(s, &text(3, 5, "5")).unwrap();
    let failed = |revision| {
        let reason = "ExtrudeCrv: noncoplanar";
        resolve(s, &outcome(3, eff.effect, revision, OUTCOME_FAILED, reason))
    };
    assert_eq!(failed(6).err(), Some(MALFORMED));
    let failed = failed(5).unwrap();
    assert_eq!(
        (failed.transition, failed.revision, failed.message.as_str()),
        (5, 5, "Error: ExtrudeCrv: noncoplanar")
    );
    nc_session_destroy(s);

    // nc_session_extrude_state: validation, other commands, stale handles, capacity.
    assert_eq!(
        unsafe { nc_session_extrude_state(SessionHandle::default(), ptr::null_mut()) },
        MALFORMED
    );
    let (pt, _) = create_command(1, 0, ptr::null());
    assert_eq!(extrude_state(pt).err(), Some(UNSUPPORTED));
    assert_eq!(
        feed(pt, &curve_point(1, [0.0; 3], "0,0,1")).err(),
        Some(MALFORMED)
    );
    nc_session_destroy(pt);
    assert_eq!(extrude_state(pt).err(), Some(STALE));
    let s = extrude_on([0.0; 3], "0,0,1");
    extrude_lines(s, &["Direction", "1,2,3"]);
    let (mut names, mut points) = ([0xAAu8; 3], [[f64::NAN; 3]; 1]);
    let mut rec = extrude_record(&mut names, &mut points);
    assert_eq!(unsafe { nc_session_extrude_state(s, &mut rec) }, CAPACITY);
    assert_eq!((rec.name_count, rec.names_len, rec.point_count), (1, 4, 1));
    assert!(points[0][0].is_nan() && names == [0xAA; 3]);
    let mut rec = extrude_record(&mut names, &mut points);
    rec.reserved[1] = 1;
    assert_eq!(unsafe { nc_session_extrude_state(s, &mut rec) }, MALFORMED);
    // Shortcuts resolve as in Python: "s" is Solid, "se" is SetBasePoint.
    nc_session_destroy(s);
    let s = extrude_on([0.0; 3], "0,0,1");
    assert_eq!(extrude_lines(s, &["s"]).message, "Solid=No");
    let r = feed(s, &text(4, 0, "se")).unwrap();
    assert_eq!(
        r.message,
        "ExtrudeCrv: pick the base point for extrusion distance"
    );
    nc_session_destroy(s);
}

#[test]
fn unified_extrude_plans_straight_and_tapered_surfaces() {
    let mut default = remembered();
    let (s, first) = create_command(92, 0, ptr::null());
    assert_eq!(first.transition, 1);
    assert!(
        first
            .prompt
            .starts_with("Select curves or surfaces to Extrude"),
        "{}",
        first.prompt
    );
    assert_eq!(feed(s, &text(1, 0, "Prof")).unwrap().transition, 1);
    let framed = feed(s, &curve_point(2, [0.0; 3], "0,0,1")).unwrap();
    assert_eq!((framed.transition, framed.message.as_str()), (1, ""));
    let eff = feed(s, &text(3, 0, "5")).unwrap();
    assert_eq!(
        (eff.transition, eff.effect_kind, eff.effect_revision),
        (2, 88, 0),
        "{}",
        eff.message
    );
    // Solid defaults No, as ExtrudeSrf: no flag bits at all by default.
    assert_eq!(eff.point, [5.0, 0.0, 0.0]);
    assert_eq!(effect_names(s, 3, eff.effect).unwrap(), vec!["Prof"]);
    assert_eq!(
        effect_points(s, 3, eff.effect).unwrap(),
        [[5.0, 0.0, 0.0], [0.0, 0.0, 1.0]]
    );
    let claimed = claim(s, 3, eff.effect, 0).unwrap();
    assert_eq!((claimed.effect_kind, claimed.effect_revision), (88, 0));
    let done = resolve(
        s,
        &outcome(3, eff.effect, 1, OUTCOME_APPLIED, "Extrusion_1"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Extrusion_1 (h=5)")
    );
    *default = 5.0;
    nc_session_destroy(s);

    // Tapered: the popup's Mode and DraftAngle; 100 degrees is clamped to 89 and flagged.
    let (s, _) = create_command(92, 0, ptr::null());
    feed(s, &text(1, 0, "Prof")).unwrap();
    feed(s, &curve_point(2, [0.0; 3], "0,0,1")).unwrap();
    assert_eq!(feed(s, &text(3, 0, "Mode=Tapered")).unwrap().transition, 1);
    assert_eq!(
        feed(s, &text(4, 0, "DraftAngle=100")).unwrap().transition,
        1
    );
    let eff = feed(s, &text(5, 0, "10")).unwrap();
    let points = effect_points(s, 5, eff.effect).unwrap();
    assert_eq!(points[0][2], 89.0);
    assert!((points[0][1] as u32) & EXTRUDE_CMD_CLAMPED != 0);
    nc_session_destroy(s);

    // BothSides with a taper asks the host to build and join two halves.
    let (s, _) = create_command(92, 0, ptr::null());
    feed(s, &text(1, 0, "Prof")).unwrap();
    feed(s, &curve_point(2, [0.0; 3], "0,0,1")).unwrap();
    feed(s, &text(3, 0, "Mode=Tapered")).unwrap();
    feed(s, &text(4, 0, "BothSides=Yes")).unwrap();
    let eff = feed(s, &text(5, 0, "4")).unwrap();
    let flags = effect_points(s, 5, eff.effect).unwrap()[0][1] as u32;
    assert_eq!(
        flags & (EXTRUDE_CMD_BOTH_SIDES | EXTRUDE_CMD_SPLIT_HALVES),
        EXTRUDE_CMD_BOTH_SIDES | EXTRUDE_CMD_SPLIT_HALVES
    );
    nc_session_destroy(s);
}

#[test]
fn unified_extrude_keep_original_vetoes_delete_input() {
    // OURS: KeepOriginal is not a reference option; with DeleteInput=Yes it keeps the input.
    let run = |opts: &[&str]| {
        let (s, _) = create_command(92, 0, ptr::null());
        feed(s, &text(1, 0, "Prof")).unwrap();
        feed(s, &curve_point(2, [0.0; 3], "0,0,1")).unwrap();
        let mut seq = 3;
        for o in opts {
            assert_eq!(feed(s, &text(seq, 0, o)).unwrap().transition, 1, "{o}");
            seq += 1;
        }
        let eff = feed(s, &text(seq, 0, "5")).unwrap();
        let flags = effect_points(s, seq, eff.effect).unwrap()[0][1] as u32;
        nc_session_destroy(s);
        let request = narwhal_command_core::extrude::ExtrudeCommandRequest {
            names: vec!["Prof".into()],
            direction: [0.0, 0.0, 1.0],
            distance: 5.0,
            taper_deg: 0.0,
            flags,
        };
        (flags, request.removes_input())
    };
    let (flags, removes) = run(&[]);
    assert_eq!(flags & (EXTRUDE_CMD_SOLID | EXTRUDE_CMD_DELETE_INPUT), 0);
    assert!(!removes, "the input stays by default");
    let (flags, removes) = run(&["Solid=Yes"]);
    assert_ne!(flags & EXTRUDE_CMD_SOLID, 0);
    assert!(!removes);
    let (_, removes) = run(&["DeleteInput=Yes"]);
    assert!(removes, "DeleteInput alone removes the input");
    let (flags, removes) = run(&["DeleteInput=Yes", "KeepOriginal=Yes"]);
    assert_ne!(flags & EXTRUDE_CMD_KEEP_ORIGINAL, 0);
    assert!(!removes, "KeepOriginal keeps the input despite DeleteInput");
    let (_, removes) = run(&["KeepOriginal=Yes"]);
    assert!(!removes);
}

fn loft(revision: u64) -> SessionHandle {
    let (s, first) = create_command(23, revision, ptr::null());
    assert_eq!(first.transition, 1);
    assert_eq!(
        first.prompt,
        "Select curves to loft ( Style=Normal  Closed=No  Point ):"
    );
    s
}

#[test]
fn loft_preselection_emits_create_loft_and_formats_applied_message() {
    let names = refs(&["r1", "r2", "r3"]);
    let ctx = top(&names);
    let (s, first) = create_command(23, 10, &ctx);
    assert_eq!(first.transition, 2);
    assert_eq!(first.effect_kind, 25);
    assert_eq!(first.effect_revision, 10);
    assert_eq!(first.point, [0.0, 0.0, 0.0]);
    assert_eq!(
        effect_names(s, first.request, first.effect).unwrap(),
        vec!["r1", "r2", "r3"]
    );
    assert_eq!(
        effect_points(s, first.request, first.effect).unwrap(),
        vec![[0.0, 0.0, 0.0]]
    );

    let claimed = claim(s, first.request, first.effect, 10).unwrap();
    assert_eq!(claimed.effect_kind, 25);
    assert_eq!(claimed.effect_revision, 10);
    assert_eq!(claimed.point, [0.0, 0.0, 0.0]);
    assert_eq!(
        claim(s, first.request, first.effect, 10).err(),
        Some(DUPLICATE)
    );

    // APPLIED must advance revision and carry a non-empty display name.
    assert_eq!(
        resolve(
            s,
            &outcome(first.request, first.effect, 10, OUTCOME_APPLIED, "Loft 1")
        )
        .err(),
        Some(MALFORMED)
    );
    assert_eq!(
        resolve(
            s,
            &outcome(first.request, first.effect, 11, OUTCOME_APPLIED, "")
        )
        .err(),
        Some(MALFORMED)
    );
    let done = resolve(
        s,
        &outcome(first.request, first.effect, 11, OUTCOME_APPLIED, "Loft 1"),
    )
    .unwrap();
    assert_eq!(done.transition, 3);
    assert_eq!(done.revision, 11);
    assert_eq!(done.message, "Created Loft 1 (Normal, 3 curves)");
    nc_session_destroy(s);
}

#[test]
fn loft_typed_curves_style_and_closed_options() {
    let s = loft(5);
    let r = feed(s, &text(1, 5, "Style")).unwrap();
    assert_eq!(r.transition, 1);
    assert_eq!(
        r.prompt,
        "Style <Normal> ( Normal  Loose  Tight  Straight  Uniform ):"
    );
    let r = feed(s, &text(2, 5, "Loose")).unwrap();
    assert_eq!(r.message, "Style=Loose");
    let r = feed(s, &text(3, 5, "Style=Bogus")).unwrap();
    assert!(r.message.contains("Style must be one of"), "{}", r.message);
    let r = feed(s, &text(4, 5, "s=u")).unwrap();
    assert_eq!(r.message, "Style=Uniform");
    let r = feed(s, &text(5, 5, "Style=Tight")).unwrap();
    assert_eq!(r.message, "Style=Tight");
    let r = feed(s, &text(6, 5, "Style=Straight")).unwrap();
    assert_eq!(r.message, "Style=Straight");
    let r = feed(s, &text(7, 5, "Closed")).unwrap();
    assert_eq!(r.message, "Closed=Yes");
    let r = feed(s, &text(8, 5, "Closed=No")).unwrap();
    assert_eq!(r.message, "Closed=No");
    let r = feed(s, &text(9, 5, "Closed=Yes")).unwrap();
    assert_eq!(r.message, "Closed=Yes");

    let r = feed(s, &text(10, 5, "c1")).unwrap();
    assert_eq!(r.message, "c1 added (1 so far) -- press Enter when done");
    let r = feed(s, &text(11, 5, "c2")).unwrap();
    assert_eq!(r.message, "c2 added (2 so far) -- press Enter when done");
    let r = feed(s, &text(12, 5, "c3")).unwrap();
    assert_eq!(r.message, "c3 added (3 so far) -- press Enter when done");
    let eff = feed(s, &input(13, 5, INPUT_ENTER)).unwrap();
    assert_eq!(eff.transition, 2);
    assert_eq!(eff.effect_kind, 25);
    assert_eq!(eff.point, [3.0, 1.0, 0.0]);
    assert_eq!(
        effect_names(s, eff.request, eff.effect).unwrap(),
        vec!["c1", "c2", "c3"]
    );
    assert_eq!(
        effect_points(s, eff.request, eff.effect).unwrap(),
        vec![[3.0, 1.0, 0.0]]
    );
    let done = resolve(
        s,
        &outcome(eff.request, eff.effect, 6, OUTCOME_APPLIED, "Loft 2"),
    )
    .unwrap();
    assert_eq!(done.transition, 3);
    assert_eq!(done.message, "Created Loft 2 (Straight, Closed, 3 curves)");
    nc_session_destroy(s);
}

#[test]
fn loft_point_taper_start_end_and_both_flows() {
    // 1. Start point -> curve -> end point.
    let s = loft(0);
    let r = feed(s, &text(1, 0, "Point")).unwrap();
    assert_eq!(r.transition, 1);
    assert_eq!(
        r.prompt,
        "Start point for loft ( Style=Normal  Closed=No  Point ):"
    );
    let r = feed(s, &text(2, 0, "Point")).unwrap();
    assert_eq!(
        r.message,
        "Loft: pick the taper point or press Enter to cancel"
    );
    let r = feed(s, &text(3, 0, "Closed=Yes")).unwrap();
    assert_eq!(r.message, "Loft: Closed and Point cannot be used together");
    assert!(r.prompt.contains("Closed=No"), "{}", r.prompt);
    let r = feed(s, &text(4, 0, "0,0,-5")).unwrap();
    assert_eq!(
        r.message,
        "Loft start point set (0, 0, -5) -- select curves to loft"
    );
    assert_eq!(
        r.prompt,
        "Select curves to loft ( Style=Normal  Closed=No  Point ):"
    );
    let r = feed(s, &text(5, 0, "Point")).unwrap();
    assert_eq!(
        r.message,
        "Loft: select at least one curve before picking the end point"
    );
    let r = feed(s, &text(6, 0, "Closed=Yes")).unwrap();
    assert_eq!(r.message, "Loft: Closed and Point cannot be used together");
    assert!(r.prompt.contains("Closed=No"), "{}", r.prompt);
    feed(s, &text(7, 0, "c1")).unwrap();
    let r = feed(s, &text(8, 0, "Point")).unwrap();
    assert_eq!(
        r.prompt,
        "End point for loft ( Style=Normal  Closed=No  Point ):"
    );
    let eff = feed(s, &text(9, 0, "0,0,5")).unwrap();
    assert_eq!(eff.transition, 2);
    assert_eq!(eff.effect_kind, 25);
    assert_eq!(eff.point, [0.0, 0.0, 3.0]);
    assert_eq!(
        effect_names(s, eff.request, eff.effect).unwrap(),
        vec!["c1"]
    );
    assert_eq!(
        effect_points(s, eff.request, eff.effect).unwrap(),
        vec![[0.0, 0.0, 3.0], [0.0, 0.0, -5.0], [0.0, 0.0, 5.0]]
    );
    let done = resolve(
        s,
        &outcome(eff.request, eff.effect, 1, OUTCOME_APPLIED, "Loft 3"),
    )
    .unwrap();
    assert_eq!(done.message, "Created Loft 3 (Normal, 1 curve, Point)");
    nc_session_destroy(s);

    // 2. Start point -> curve -> Enter (start-point only).
    let s = loft(0);
    feed(s, &text(1, 0, "Point")).unwrap();
    feed(s, &text(2, 0, "1,2,-3")).unwrap();
    feed(s, &text(3, 0, "c1")).unwrap();
    let eff = feed(s, &input(4, 0, INPUT_ENTER)).unwrap();
    assert_eq!(eff.transition, 2);
    assert_eq!(
        effect_points(s, eff.request, eff.effect).unwrap(),
        vec![[0.0, 0.0, 1.0], [1.0, 2.0, -3.0]]
    );
    nc_session_destroy(s);

    // 3. Selection + Point -> viewport pick (end-point only).
    let s = loft(0);
    let sel = refs(&["c1", "c2"]);
    let ctx = top(&sel);
    let r = feed(s, &with_context(text(1, 0, "Point"), &ctx)).unwrap();
    assert_eq!(
        r.prompt,
        "End point for loft ( Style=Normal  Closed=No  Point ):"
    );
    let eff = feed(s, &point(2, 0, [0.0, 0.0, 10.0])).unwrap();
    assert_eq!(eff.transition, 2);
    assert_eq!(
        effect_names(s, eff.request, eff.effect).unwrap(),
        vec!["c1", "c2"]
    );
    assert_eq!(
        effect_points(s, eff.request, eff.effect).unwrap(),
        vec![[0.0, 0.0, 2.0], [0.0, 0.0, 10.0]]
    );
    nc_session_destroy(s);
}

#[test]
fn loft_refusals_cancellations_and_failed_kernel_atomicity() {
    // Closed=Yes + Point refused.
    let s = loft(0);
    feed(s, &text(1, 0, "Closed=Yes")).unwrap();
    let r = feed(s, &text(2, 0, "Point")).unwrap();
    assert_eq!(r.transition, 1);
    assert_eq!(r.message, "Loft: Closed and Point cannot be used together");
    let cancel = feed(s, &input(3, 0, INPUT_CANCEL)).unwrap();
    assert_eq!(cancel.transition, 4);
    assert_eq!(cancel.message, "Loft cancelled");
    nc_session_destroy(s);

    // All-point loft with no curves refused.
    let s = loft(0);
    feed(s, &text(1, 0, "Point")).unwrap();
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    let end = feed(s, &input(3, 0, INPUT_ENTER)).unwrap();
    assert_eq!(end.transition, 4);
    assert_eq!(
        end.message,
        "Loft: select at least one curve (all-point loft is invalid)"
    );
    nc_session_destroy(s);

    // Empty Enter at curve prompt or while picking point cancels cleanly.
    let s = loft(0);
    let end = feed(s, &input(1, 0, INPUT_ENTER)).unwrap();
    assert_eq!(
        (end.transition, end.message.as_str()),
        (4, "Loft cancelled")
    );
    nc_session_destroy(s);

    let s = loft(0);
    feed(s, &text(1, 0, "Point")).unwrap();
    let end = feed(s, &input(2, 0, INPUT_ENTER)).unwrap();
    assert_eq!(
        (end.transition, end.message.as_str()),
        (4, "Loft cancelled")
    );
    nc_session_destroy(s);

    // FAILED kernel outcome must keep base revision; advancing revision on FAILED is MALFORMED.
    let names = refs(&["c1", "c2"]);
    let ctx = top(&names);
    let (s, eff) = create_command(23, 7, &ctx);
    assert_eq!(eff.transition, 2);
    assert_eq!(
        resolve(
            s,
            &outcome(
                eff.request,
                eff.effect,
                8,
                OUTCOME_FAILED,
                "closed loft requires at least 3 curves"
            )
        )
        .err(),
        Some(MALFORMED)
    );
    let failed = resolve(
        s,
        &outcome(
            eff.request,
            eff.effect,
            7,
            OUTCOME_FAILED,
            "closed loft requires at least 3 curves",
        ),
    )
    .unwrap();
    assert_eq!(failed.transition, 5);
    assert_eq!(failed.revision, 7);
    assert_eq!(
        failed.message,
        "Error: closed loft requires at least 3 curves"
    );
    nc_session_destroy(s);

    // Destroying a session with a pending CREATE_LOFT abandons it cleanly.
    let (s, eff) = create_command(23, 3, &ctx);
    assert_eq!(eff.transition, 2);
    assert_eq!(nc_session_destroy(s), OK);
    assert_eq!(nc_session_destroy(s), STALE);
}

type LoftRow = (u32, u32, u32, u32, [f64; 3], String);

/// `(step, pending option, flags, style, start, names)`, or the refusal status.
fn loft_state(s: SessionHandle, capacity: usize) -> Result<LoftRow, i32> {
    let mut names = vec![0xAAu8; capacity];
    let mut rec = LoftStateRecord {
        version: ABI_VERSION,
        size: size_of::<LoftStateRecord>() as u32,
        step: u32::MAX,
        pending_option: u32::MAX,
        flags: u32::MAX,
        style: u32::MAX,
        name_count: u32::MAX,
        reserved: 0,
        start: [f64::NAN; 3],
        names: names.as_mut_ptr(),
        names_capacity: capacity,
        names_len: usize::MAX,
    };
    match unsafe { nc_session_loft_state(s, &mut rec) } {
        OK => {
            names.truncate(rec.names_len);
            Ok((
                rec.step,
                rec.pending_option,
                rec.flags,
                rec.style,
                rec.start,
                String::from_utf8(names).unwrap(),
            ))
        }
        status => {
            assert!(names.iter().all(|b| *b == 0xAA), "a refusal writes no name");
            Err(status)
        }
    }
}

#[test]
fn loft_state_reports_the_step_options_points_and_names() {
    let none = || [0.0; 3];
    let s = loft(0);
    assert_eq!(loft_state(s, 0), Ok((0, 0, 0, 0, none(), String::new())));
    feed(s, &text(1, 0, "Style")).unwrap();
    assert_eq!(loft_state(s, 0), Ok((0, 1, 0, 0, none(), String::new())));
    feed(s, &text(2, 0, "Uniform")).unwrap();
    feed(s, &text(3, 0, "Closed=Yes")).unwrap();
    let state = loft_state(s, 0);
    assert_eq!(state, Ok((0, 0, LOFT_CLOSED, 4, none(), String::new())));
    feed(s, &text(4, 0, "Closed=No")).unwrap();
    feed(s, &text(5, 0, "Point")).unwrap();
    let state = loft_state(s, 0);
    assert_eq!(state, Ok((1, 0, LOFT_POINT, 4, none(), String::new())));
    feed(s, &text(6, 0, "1,2,-5")).unwrap();
    feed(s, &text(7, 0, "a")).unwrap();
    feed(s, &text(8, 0, "bc")).unwrap();
    let flags = LOFT_POINT | LOFT_START;
    let held = (0, 0, flags, 4, [1.0, 2.0, -5.0], "a\0bc".to_owned());
    assert_eq!(loft_state(s, 4), Ok(held.clone()));
    assert_eq!(loft_state(s, 3), Err(CAPACITY));
    feed(s, &text(9, 0, "Point")).unwrap();
    assert_eq!(
        loft_state(s, 4),
        Ok((2, held.1, held.2, held.3, held.4, held.5))
    );
    feed(s, &input(10, 0, INPUT_CANCEL)).unwrap();
    assert_eq!(loft_state(s, 4), Err(CLOSED));
    nc_session_destroy(s);
    assert_eq!(loft_state(s, 4), Err(STALE));
    let (point, _) = create_command(1, 0, ptr::null());
    assert_eq!(loft_state(point, 4), Err(UNSUPPORTED));
    nc_session_destroy(point);
    let null = unsafe { nc_session_loft_state(SessionHandle::default(), ptr::null_mut()) };
    assert_eq!(null, MALFORMED);
}

#[test]
fn loft_refuses_unknown_typed_names_and_keeps_prompting() {
    let unknown = |s, request, names: &[&str]| {
        let held = refs(names);
        feed(
            s,
            &with_context(input(request, 0, INPUT_UNKNOWN_NAMES), &top(&held)),
        )
    };
    let s = loft(0);
    feed(s, &text(1, 0, "Style=Loose")).unwrap();
    assert_eq!(
        unknown(s, 2, &["a"]).err(),
        Some(MALFORMED),
        "nothing typed"
    );
    for (i, name) in ["a", "it's", "b"].iter().enumerate() {
        feed(s, &text(2 + i as u64, 0, name)).unwrap();
    }
    assert_eq!(unknown(s, 5, &["c"]).err(), Some(MALFORMED), "never typed");
    assert_eq!(unknown(s, 5, &[]).err(), Some(MALFORMED));
    let r = unknown(s, 5, &["a", "it's"]).unwrap();
    assert_eq!(
        (r.transition, r.message.as_str(), r.prompt.as_str()),
        (
            1,
            "Loft: no objects named 'a', \"it's\"",
            "Select curves to loft ( Style=Loose  Closed=No  Point ):"
        )
    );
    // The whole typed set is dropped: the next one starts empty.
    assert_eq!(loft_state(s, 8), Ok((0, 0, 0, 1, [0.0; 3], String::new())));
    assert_eq!(
        feed(s, &text(6, 0, "x")).unwrap().message,
        "x added (1 so far) -- press Enter when done"
    );
    assert_eq!(
        unknown(s, 7, &["x"]).unwrap().message,
        "Loft: no object named 'x'"
    );
    feed(s, &text(8, 0, "x")).unwrap();
    feed(s, &text(9, 0, "Style")).unwrap();
    assert_eq!(
        unknown(s, 10, &["x"]).err(),
        Some(MALFORMED),
        "asking Style"
    );
    feed(s, &text(10, 0, "Tight")).unwrap();
    feed(s, &text(11, 0, "Point")).unwrap();
    assert_eq!(
        unknown(s, 12, &["x"]).err(),
        Some(MALFORMED),
        "asking a point"
    );
    nc_session_destroy(s);
    let (copy, _) = create_command(4, 0, ptr::null());
    feed(copy, &text(1, 0, "x")).unwrap();
    assert_eq!(unknown(copy, 2, &["x"]).err(), Some(MALFORMED), "only Loft");
    nc_session_destroy(copy);
}

#[test]
fn rotate_copy_toggles_across_all_steps_and_loops_until_enter() {
    let _rotate = rotate_lock();
    let selected = ["P"];
    let r = refs(&selected);
    let ctx = top(&r);
    let bits = |v: &[[f64; 3]]| v.iter().flatten().map(|x| x.to_bits()).collect::<Vec<_>>();

    // Toggle Copy=Yes at the centre prompt, verify prompt updates, bitwise matrix + centre,
    // COPY_TRANSFORMED (11), and Rotated copy(ies) outcome wording.
    let (s, _) = create_command(10, 3, &ctx);
    let on = feed(s, &with_context(text(1, 3, "c"), &ctx)).unwrap();
    assert_eq!(
        (on.transition, on.message.as_str(), on.prompt.as_str()),
        (
            1,
            "Copy=Yes",
            "Center of rotation ( Copy=Yes  UseLastCenter ):"
        )
    );
    let bad = feed(s, &with_context(text(2, 3, "Copy=maybe"), &ctx)).unwrap();
    assert_eq!(
        (bad.transition, bad.message.as_str()),
        (1, "Copy expects Yes or No (got 'maybe')")
    );
    feed(s, &with_context(text(3, 3, "1,1,0"), &ctx)).unwrap();
    // MEASURED (reference): Copy=Yes asks for another angle after each copy until Enter,
    // and every copy is built by ONE effect (one Undo).
    let again = feed(s, &with_context(text(4, 3, "30"), &ctx)).unwrap();
    assert_eq!(
        (again.transition, again.prompt.as_str()),
        (
            1,
            "Angle or first reference point ( Copy=Yes  UseLastCenter ):"
        )
    );
    feed(s, &with_context(text(5, 3, "90"), &ctx)).unwrap();
    let e = feed(s, &with_context(input(6, 3, INPUT_ENTER), &ctx)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 33));
    let pts = effect_points(s, 6, e.effect).unwrap();
    // Rows per copy: the three rotation rows, then the translation (the columns transposed).
    let want_30 = columns([
        ["0x1.bb67ae8584cabp-1", "0x1.fffffffffffffp-2", ZERO],
        ["-0x1.fffffffffffffp-2", "0x1.bb67ae8584cabp-1", ZERO],
        [ZERO, ZERO, ONE],
        ["0x1.4498517a7b354p-1", "-0x1.76cf5d0b09954p-2", ZERO],
    ]);
    let rows = |c: &[[f64; 3]]| -> Vec<[f64; 3]> {
        let mut r: Vec<[f64; 3]> = (0..3).map(|i| [c[0][i], c[1][i], c[2][i]]).collect();
        r.push(c[3]);
        r
    };
    assert_eq!(pts.len(), 8, "two copies, four rows each");
    assert_eq!(bits(&pts[..4]), bits(&rows(&want_30)));
    assert_eq!(effect_names(s, 6, e.effect).unwrap(), ["P"]);
    let done = resolve(s, &outcome(6, e.effect, 4, OUTCOME_APPLIED, "2")).unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Rotated 2 copy(ies)")
    );
    nc_session_destroy(s);

    // Enter before any copy still ends without a document change.
    let (s, _) = create_command(10, 3, &ctx);
    feed(s, &with_context(text(1, 3, "Copy=Yes"), &ctx)).unwrap();
    feed(s, &with_context(text(2, 3, "1,1,0"), &ctx)).unwrap();
    let end = feed(s, &with_context(input(3, 3, INPUT_ENTER), &ctx)).unwrap();
    assert_ne!(end.transition, 2, "{end:?}");
    nc_session_destroy(s);

    // Toggling Copy on then off returns to TRANSFORM_OBJECTS (10).
    let (s, _) = create_command(10, 3, &ctx);
    feed(s, &with_context(text(1, 3, "Copy=Yes"), &ctx)).unwrap();
    let off = feed(s, &with_context(text(2, 3, "c"), &ctx)).unwrap();
    assert_eq!(
        (off.transition, off.message.as_str(), off.prompt.as_str()),
        (
            1,
            "Copy=No",
            "Center of rotation ( Copy=No  UseLastCenter ):"
        )
    );
    feed(s, &with_context(text(3, 3, "1,1,0"), &ctx)).unwrap();
    let e = feed(s, &with_context(text(4, 3, "30"), &ctx)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 10));
    let done = resolve(s, &outcome(4, e.effect, 3, OUTCOME_APPLIED, "1")).unwrap();
    assert_eq!(done.message, "Rotated 1 object(s)");
    nc_session_destroy(s);

    // Toggling Copy at the added "Second reference point" step works identically.
    let (s, second) = transform(10, &["1,1,0", "2,1,0"]);
    assert_eq!(
        second.prompt,
        "Second reference point ( Copy=No  UseLastCenter ):"
    );
    let toggled = feed(s, &with_context(text(3, 3, "c"), &ctx)).unwrap();
    assert_eq!(
        (
            toggled.transition,
            toggled.message.as_str(),
            toggled.prompt.as_str()
        ),
        (
            1,
            "Copy=Yes",
            "Second reference point ( Copy=Yes  UseLastCenter ):"
        )
    );
    let bad = feed(s, &with_context(text(4, 3, "Copy=bad"), &ctx)).unwrap();
    assert_eq!(
        (bad.transition, bad.message.as_str()),
        (1, "Copy expects Yes or No (got 'bad')")
    );
    let again = feed(s, &with_context(text(5, 3, "1,3,0"), &ctx)).unwrap();
    assert_eq!(
        (again.transition, again.prompt.as_str()),
        (
            1,
            "Angle or first reference point ( Copy=Yes  UseLastCenter ):"
        )
    );
    let e = feed(s, &with_context(input(6, 3, INPUT_ENTER), &ctx)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 33));
    let pts = effect_points(s, 6, e.effect).unwrap();
    let want_90 = [
        [hex("0x1.1a62633145c07p-54"), hex("-0x1.0p+0"), 0.0],
        [1.0, hex("0x1.1a62633145c07p-54"), 0.0],
        [0.0, 0.0, 1.0],
        [2.0, 0.0, 0.0],
    ];
    assert_eq!(bits(&pts), bits(&want_90));
    // Committed, so the next Rotate starts with Copy=Yes (checked below).
    let done = resolve(s, &outcome(6, e.effect, 4, OUTCOME_APPLIED, "1")).unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Rotated 1 copy(ies)")
    );
    nc_session_destroy(s);

    // Toggling Copy at step 0 (Select objects to rotate) works before objects are confirmed.
    let (s, _) = create_command(10, 0, ptr::null());
    let on = feed(s, &text(1, 0, "Copy=Yes")).unwrap();
    assert_eq!(
        (on.transition, on.message.as_str(), on.prompt.as_str()),
        (
            1,
            "Copy=Yes",
            "Select objects to rotate ( Copy=Yes  UseLastCenter ):"
        )
    );
    feed(s, &text(2, 0, "P")).unwrap();
    feed(s, &input(3, 0, INPUT_ENTER)).unwrap();
    feed(s, &text(4, 0, "1,1,0")).unwrap();
    feed(s, &text(5, 0, "30")).unwrap();
    let e = feed(s, &input(6, 0, INPUT_ENTER)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 33));
    nc_session_destroy(s);

    // The committed Copy=Yes rotation above is remembered by the next Rotate (MEASURED
    // reference); a committed Copy=No rotation puts it back for the other tests.
    let (s, fresh) = create_command(10, 3, &ctx);
    assert_eq!(
        fresh.prompt,
        "Center of rotation ( Copy=Yes  UseLastCenter ):"
    );
    feed(s, &with_context(text(1, 3, "Copy=No"), &ctx)).unwrap();
    feed(s, &with_context(text(2, 3, "1,1,0"), &ctx)).unwrap();
    let e = feed(s, &with_context(text(3, 3, "30"), &ctx)).unwrap();
    let done = resolve(s, &outcome(3, e.effect, 3, OUTCOME_APPLIED, "1")).unwrap();
    assert_eq!(done.message, "Rotated 1 object(s)");
    nc_session_destroy(s);
    let (s, fresh) = create_command(10, 3, &ctx);
    assert_eq!(
        fresh.prompt,
        "Center of rotation ( Copy=No  UseLastCenter ):"
    );
    nc_session_destroy(s);
}

#[test]
fn rotate_use_last_center_refuses_at_wrong_step_or_without_history_and_takes_host_point() {
    let _rotate = rotate_lock();
    let selected = ["P"];
    let r = refs(&selected);
    let ctx = top(&r);

    // At step 0 (Select objects to rotate): refused as wrong step.
    let (s, _) = create_command(10, 0, ptr::null());
    let wrong0 = feed(s, &text(1, 0, "u")).unwrap();
    assert_eq!(
        (
            wrong0.transition,
            wrong0.message.as_str(),
            wrong0.prompt.as_str()
        ),
        (
            1,
            "Rotate: UseLastCenter answers the center of rotation prompt",
            "Select objects to rotate ( Copy=No  UseLastCenter ):"
        )
    );
    nc_session_destroy(s);

    // At step 1 (Center of rotation) with no host-supplied point: no previous center yet.
    let (s, _) = create_command(10, 0, &ctx);
    for (req, typed) in [(1, "UseLastCenter"), (2, "u")] {
        let none = feed(s, &with_context(text(req, 0, typed), &ctx)).unwrap();
        assert_eq!(
            (none.transition, none.message.as_str(), none.prompt.as_str()),
            (
                1,
                "Rotate: there is no previous center of rotation yet",
                "Center of rotation ( Copy=No  UseLastCenter ):"
            )
        );
    }
    let val = feed(s, &with_context(text(3, 0, "UseLastCenter=Yes"), &ctx)).unwrap();
    assert_eq!(
        (val.transition, val.message.as_str()),
        (1, "UseLastCenter does not take a value")
    );
    // Host supplies the previous centre as INPUT_POINT (just like Move/Scale Enter defaults).
    let accepted = feed(s, &with_context(point(4, 0, [5.0, 5.0, 0.0]), &ctx)).unwrap();
    assert_eq!(
        (
            accepted.transition,
            accepted.message.as_str(),
            accepted.prompt.as_str()
        ),
        (
            1,
            "",
            "Angle or first reference point ( Copy=No  UseLastCenter ):"
        )
    );
    // At step 2 (Angle or first reference point): refused as wrong step.
    let wrong2 = feed(s, &with_context(text(5, 0, "UseLastCenter"), &ctx)).unwrap();
    assert_eq!(
        (
            wrong2.transition,
            wrong2.message.as_str(),
            wrong2.prompt.as_str()
        ),
        (
            1,
            "Rotate: UseLastCenter answers the center of rotation prompt",
            "Angle or first reference point ( Copy=No  UseLastCenter ):"
        )
    );
    // Relative reference point uses the reused centre (5, 5, 0) as base -> (6, 5, 0).
    let first = feed(s, &with_context(text(6, 0, "r1,0,0"), &ctx)).unwrap();
    assert_eq!(
        first.prompt,
        "Second reference point ( Copy=No  UseLastCenter ):"
    );
    // At step 3 (Second reference point): refused as wrong step; =value still refused.
    let wrong3 = feed(s, &with_context(text(7, 0, "u"), &ctx)).unwrap();
    assert_eq!(
        (
            wrong3.transition,
            wrong3.message.as_str(),
            wrong3.prompt.as_str()
        ),
        (
            1,
            "Rotate: UseLastCenter answers the center of rotation prompt",
            "Second reference point ( Copy=No  UseLastCenter ):"
        )
    );
    let val3 = feed(s, &with_context(text(8, 0, "UseLastCenter=1"), &ctx)).unwrap();
    assert_eq!(
        (val3.transition, val3.message.as_str()),
        (1, "UseLastCenter does not take a value")
    );
    // Complete with second reference point (5, 6, 0) -> +90 deg about (5, 5, 0).
    let e = feed(s, &with_context(text(9, 0, "5,6,0"), &ctx)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 10));
    let pts = effect_points(s, 9, e.effect).unwrap();
    assert_eq!(pts[4], [5.0, 5.0, 0.0]);
    // Rotation by +90 about (5,5,0) maps (6,5,0) -> (5,6,0): col3 = [10, 0, 0].
    assert!((pts[3][0] - 10.0).abs() < 1e-12 && pts[3][1].abs() < 1e-12);
    nc_session_destroy(s);
}

// ------------------------------------------------------------------ Circle (#220)
// MEASURED in the Blender host (2026-12-04, commands.py CircleCmd through app_state): the
// prompts below are Python's without the host's sticky "<r>" default, which the host owns
// (it shows it and feeds it as typed text on Enter, as Scale's factor default).
// MEASURED in the reference CAD application (#397): each step lists only its own options.

// The CPlane MEASURED above: origin (1, -2, 0.5), x (0.6, 0.8, 0), y (0, 0, 1).

#[test]
fn mirror_copy_toggles_between_copy_and_in_place_transform() {
    let selected = ["P"];
    let r = refs(&selected);
    let ctx = top(&r);
    let (s, begin) = create_command(12, 3, &ctx);
    assert_eq!(
        begin.prompt,
        "Start of mirror plane ( 3Point  Copy=Yes  XAxis  YAxis  ZAxis  Object ):"
    );
    // Toggle off with abbreviation `c`.
    let off = feed(s, &with_context(text(1, 3, "c"), &ctx)).unwrap();
    assert_eq!((off.transition, off.message.as_str()), (1, "Copy=No"));
    assert_eq!(
        off.prompt,
        "Start of mirror plane ( 3Point  Copy=No  XAxis  YAxis  ZAxis  Object ):"
    );
    // Invalid Copy value re-prompts.
    let bad = feed(s, &with_context(text(2, 3, "Copy=maybe"), &ctx)).unwrap();
    assert_eq!(
        (bad.transition, bad.message.as_str()),
        (1, "Copy expects Yes or No (got 'maybe')")
    );
    // Complete in-place mirror -> TRANSFORM_OBJECTS (10), bitwise identical matrix.
    feed(s, &with_context(text(3, 3, "0.3,0.7,0"), &ctx)).unwrap();
    let e = feed(s, &with_context(text(4, 3, "2.1,-1.9,0"), &ctx)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 10));
    let points = effect_points(s, e.request, e.effect).unwrap();
    let want = columns([
        ["-0x1.6872b020c49b4p-2", "-0x1.df3b645a1cac0p-1", ZERO],
        ["-0x1.df3b645a1cac0p-1", "0x1.6872b020c49b8p-2", ZERO],
        [ZERO, ZERO, ONE],
        ["0x1.0f9096bb98c7dp+0", "0x1.780346dc5d639p-1", ZERO],
    ]);
    let bits = |v: &[[f64; 3]]| v.iter().flatten().map(|x| x.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&points), bits(&want));
    assert_eq!(effect_names(s, e.request, e.effect).unwrap(), ["P"]);
    // In-place mirror resolves by count with "Mirrored <n> object(s)".
    assert_eq!(
        resolve(s, &outcome(e.request, e.effect, 3, OUTCOME_APPLIED, "2")).unwrap_err(),
        MALFORMED
    );
    let done = resolve(s, &outcome(e.request, e.effect, 3, OUTCOME_APPLIED, "1")).unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Mirrored 1 object(s)")
    );
    nc_session_destroy(s);

    // Toggle Copy=No then Copy=Yes back on -> COPY_TRANSFORMED (11).
    let (s, e) = transform(12, &["Copy=No", "Copy=Yes", "0,0,0", "1,1,0"]);
    assert_eq!((e.transition, e.effect_kind), (2, 11));
    let done = resolve(
        s,
        &outcome(e.request, e.effect, 4, OUTCOME_APPLIED, "Mirror1"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Mirrored 1 copy(ies): Mirror1")
    );
    nc_session_destroy(s);
}

#[test]
fn mirror_three_point_prompts_matrices_refusals_and_third_step_options() {
    // Chosen BEFORE selection: allowed at step 0, then prompts First/Second/Third point.
    let empty_ctx = top(&[]);
    let (s, begin) = create_command(12, 3, &empty_ctx);
    assert!(begin.prompt.starts_with("Select objects to mirror"));
    let r = feed(s, &with_context(text(1, 3, "3Point"), &empty_ctx)).unwrap();
    assert_eq!(
        (r.transition, r.message.as_str()),
        (1, "Mirror: 3Point -- pick three points on the mirror plane")
    );
    assert!(r.prompt.starts_with("Select objects to mirror"));
    feed(s, &with_context(text(2, 3, "Box1"), &empty_ctx)).unwrap();
    let p1_prompt = feed(s, &with_context(input(3, 3, INPUT_ENTER), &empty_ctx)).unwrap();
    assert_eq!(
        p1_prompt.prompt,
        "First point of mirror plane ( 3Point  Copy=Yes  XAxis  YAxis  ZAxis  Object ):"
    );
    let p2_prompt = feed(s, &with_context(text(4, 3, "0.3,0.7,0.2"), &empty_ctx)).unwrap();
    assert_eq!(
        p2_prompt.prompt,
        "Second point of mirror plane ( Copy=Yes ):"
    );
    // Refused after the first plane point.
    let late = feed(s, &with_context(text(5, 3, "3Point"), &empty_ctx)).unwrap();
    assert_eq!(
        (late.transition, late.message.as_str()),
        (1, "Mirror: 3Point is chosen before the first plane point")
    );
    let p3_prompt = feed(s, &with_context(text(6, 3, "2.1,-1.9,1.4"), &empty_ctx)).unwrap();
    assert_eq!(
        (
            p3_prompt.transition,
            p3_prompt.message.as_str(),
            p3_prompt.prompt.as_str()
        ),
        (
            1,
            "",
            "Third point of mirror plane ( 3Point  Copy=Yes  XAxis  YAxis  ZAxis  Object  SubCrv ):"
        )
    );
    // Options still work at the Third point prompt (Copy toggle + late 3Point refusal + SubCrv).
    let toggle = feed(s, &with_context(text(7, 3, "Copy=No"), &empty_ctx)).unwrap();
    assert_eq!((toggle.transition, toggle.message.as_str()), (1, "Copy=No"));
    assert_eq!(
        toggle.prompt,
        "Third point of mirror plane ( 3Point  Copy=No  XAxis  YAxis  ZAxis  Object  SubCrv ):"
    );
    let late3 = feed(s, &with_context(text(8, 3, "3Point"), &empty_ctx)).unwrap();
    assert_eq!(
        (late3.transition, late3.message.as_str()),
        (1, "Mirror: 3Point is chosen before the first plane point")
    );
    let subcrv = feed(s, &with_context(text(9, 3, "SubCrv"), &empty_ctx)).unwrap();
    assert_eq!(
        (subcrv.transition, subcrv.message.as_str()),
        (1, "Mirror: the SubCrv option is not implemented yet")
    );
    // Third point -> exact Python bitwise matrix, Copy=No -> TRANSFORM_OBJECTS (10).
    let e = feed(s, &with_context(text(10, 3, "-0.5,1.1,3.3"), &empty_ctx)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 10));
    let points = effect_points(s, e.request, e.effect).unwrap();
    let want = columns([
        [
            "-0x1.ed38fd2d07d18p-3",
            "-0x1.e685aa2d0af07p-1",
            "-0x1.94b0f1c2d314ap-3",
        ],
        [
            "-0x1.e685aa2d0af07p-1",
            "0x1.16d5c0008eb8ap-2",
            "-0x1.35ea6d99fe931p-3",
        ],
        [
            "-0x1.94b0f1c2d314ap-3",
            "-0x1.35ea6d99fe931p-3",
            "0x1.efe35f4afa981p-1",
        ],
        [
            "0x1.13b224b31fcc8p+0",
            "0x1.a6429bbb6adbap-1",
            "0x1.5f3ce29d75d9dp-3",
        ],
    ]);
    let bits = |v: &[[f64; 3]]| v.iter().flatten().map(|x| x.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&points), bits(&want));
    nc_session_destroy(s);

    // Collinear 3Point points refuse with Python's exact wording.
    let (s, done) = transform(12, &["3Point", "0,0,0", "1,0,0", "2,0,0"]);
    assert_eq!(
        (done.transition, done.effect, done.message.as_str()),
        (4, 0, "Mirror: those points do not define a mirror plane")
    );
    nc_session_destroy(s);

    // Enter at the third point cancels; relative coordinate reads from the second point.
    let (s, _) = transform(12, &["3Point", "0,0,0", "1,0,0"]);
    let cancel = feed(s, &input(4, 3, INPUT_ENTER)).unwrap();
    assert_eq!(
        (cancel.transition, cancel.message.as_str()),
        (4, "Mirror cancelled")
    );
    nc_session_destroy(s);

    // Relative @0,0,1 from (1,0,0) -> (1,0,1), xz plane (y -> -y).
    let (s, e) = transform(12, &["3Point", "0,0,0", "1,0,0", "@0,0,1"]);
    assert_eq!((e.transition, e.effect_kind), (2, 11));
    let pts = effect_points(s, e.request, e.effect).unwrap();
    assert_eq!(pts[0], [1.0, 0.0, 0.0]);
    assert_eq!(pts[1], [0.0, -1.0, 0.0]);
    assert_eq!(pts[2], [0.0, 0.0, 1.0]);
    assert_eq!(pts[3], [0.0, 0.0, 0.0]);
    nc_session_destroy(s);
}

#[test]
fn mirror_axes_use_active_cplane_and_refuse_before_selection() {
    let empty_ctx = top(&[]);
    let (s, _) = create_command(12, 3, &empty_ctx);
    for (req, axis, expected) in [
        (1, "XAxis", "Mirror: select the objects before XAxis"),
        (2, "YAxis", "Mirror: select the objects before YAxis"),
        (3, "ZAxis", "Mirror: select the objects before ZAxis"),
    ] {
        let r = feed(s, &with_context(text(req, 3, axis), &empty_ctx)).unwrap();
        assert_eq!((r.transition, r.message.as_str()), (1, expected));
    }
    nc_session_destroy(s);

    // Tilted CPlane (measured from Python cplane.CPlane((1.5,-2,0.5), (0.6,0.8,0), (-0.48,0.36,0.8))).
    let selected = ["P"];
    let r = refs(&selected);
    let tilted = ContextRecord {
        origin: [1.5, -2.0, 0.5],
        xaxis: [
            hex("0x1.3333333333333p-1"),
            hex("0x1.999999999999ap-1"),
            0.0,
        ],
        yaxis: [
            hex("-0x1.eb851eb851eb8p-2"),
            hex("0x1.70a3d70a3d70ap-2"),
            hex("0x1.999999999999ap-1"),
        ],
        zaxis: [
            hex("0x1.47ae147ae147cp-1"),
            hex("-0x1.eb851eb851eb8p-2"),
            hex("0x1.3333333333333p-1"),
        ],
        ..top(&r)
    };
    let bits = |v: &[[f64; 3]]| v.iter().flatten().map(|x| x.to_bits()).collect::<Vec<_>>();
    let cases = [
        (
            "XAxis",
            11u32,
            false,
            [
                [
                    "0x1.141205bc01a37p-1",
                    "0x1.61e4f765fd8adp-2",
                    "0x1.89374bc6a7efap-1",
                ],
                [
                    "0x1.61e4f765fd8adp-2",
                    "0x1.7b4a2339c0ebfp-1",
                    "-0x1.26e978d4fdf3bp-1",
                ],
                [
                    "0x1.89374bc6a7efap-1",
                    "-0x1.26e978d4fdf3bp-1",
                    "-0x1.1eb851eb851f0p-2",
                ],
                [
                    "0x1.ff2e48e8a71dep-1",
                    "-0x1.7f62b6ae7d566p-1",
                    "-0x1.a9fbe76c8b43ap+0",
                ],
            ],
        ),
        (
            "YAxis",
            10u32,
            true,
            [
                ["0x1.1eb851eb851ecp-2", "-0x1.eb851eb851eb8p-1", ZERO],
                ["-0x1.eb851eb851eb8p-1", "-0x1.1eb851eb851f0p-2", ZERO],
                [ZERO, ZERO, ONE],
                ["-0x1.ae147ae147ae0p-1", "-0x1.1eb851eb851eep+0", ZERO],
            ],
        ),
        (
            "ZAxis",
            11u32,
            false,
            [
                [
                    "0x1.72474538ef340p-3",
                    "0x1.3a92a30553262p-1",
                    "-0x1.89374bc6a7efbp-1",
                ],
                [
                    "0x1.3a92a30553262p-1",
                    "0x1.141205bc01a37p-1",
                    "0x1.26e978d4fdf3bp-1",
                ],
                [
                    "-0x1.89374bc6a7efbp-1",
                    "0x1.26e978d4fdf3bp-1",
                    "0x1.1eb851eb851ecp-2",
                ],
                [
                    "0x1.6bb98c7e28242p+1",
                    "-0x1.10cb295e9e1b1p+1",
                    "0x1.54fdf3b645a1dp+1",
                ],
            ],
        ),
    ];
    for (axis, expected_kind, copy_no, want) in cases {
        let (s, _) = create_command(12, 3, &tilted);
        let mut req = 1;
        if copy_no {
            feed(s, &with_context(text(req, 3, "Copy=No"), &tilted)).unwrap();
            req += 1;
        }
        let e = feed(s, &with_context(text(req, 3, axis), &tilted)).unwrap();
        assert_eq!((e.transition, e.effect_kind), (2, expected_kind), "{axis}");
        let points = effect_points(s, e.request, e.effect).unwrap();
        assert_eq!(bits(&points), bits(&columns(want)), "{axis}");
        assert_eq!(effect_names(s, e.request, e.effect).unwrap(), ["P"]);
        nc_session_destroy(s);
    }
    // Axis option also works after the first plane point is already picked.
    let (s, e) = transform(12, &["5,5,0", "ZAxis"]);
    assert_eq!((e.transition, e.effect_kind), (2, 11));
    nc_session_destroy(s);
}

#[test]
fn mirror_object_prompts_refusals_and_resolves_via_host_plane() {
    // Before selection: refused by name.
    let empty_ctx = top(&[]);
    let (s, _) = create_command(12, 3, &empty_ctx);
    let r = feed(s, &with_context(text(1, 3, "Object"), &empty_ctx)).unwrap();
    assert_eq!(
        (r.transition, r.message.as_str()),
        (1, "Mirror: select the objects before Object")
    );
    nc_session_destroy(s);

    // After first plane point: refused by name.
    let (s, late) = transform(12, &["0,0,0", "Object"]);
    assert_eq!(
        (late.transition, late.message.as_str()),
        (1, "Mirror: Object is chosen before the first plane point")
    );
    nc_session_destroy(s);

    // At step 1: switches to planar-surface prompt; options and empty Enter run natively;
    // a surface name returns UNSUPPORTED (unchanged) so the host resolves the OCCT plane and
    // feeds INPUT_POINT(origin) with cplane.z = normal.
    let selected = ["P"];
    let r = refs(&selected);
    let ctx = top(&r);
    let (s, _) = create_command(12, 3, &ctx);
    let obj_step = feed(s, &with_context(text(1, 3, "Object"), &ctx)).unwrap();
    assert_eq!(
        (
            obj_step.transition,
            obj_step.message.as_str(),
            obj_step.prompt.as_str()
        ),
        (
            1,
            "",
            "Select planar surface for the mirror plane ( 3Point  Copy=Yes  XAxis  YAxis  ZAxis  Object ):"
        )
    );
    // Empty Enter with empty selection says "Nothing selected".
    let nothing = feed(s, &with_context(input(2, 3, INPUT_ENTER), &empty_ctx)).unwrap();
    assert_eq!(
        (nothing.transition, nothing.message.as_str()),
        (1, "Nothing selected")
    );
    // Toggle Copy=No while in Object mode.
    let toggle = feed(s, &with_context(text(3, 3, "Copy=No"), &ctx)).unwrap();
    assert_eq!((toggle.transition, toggle.message.as_str()), (1, "Copy=No"));
    assert!(toggle
        .prompt
        .starts_with("Select planar surface for the mirror plane ( 3Point  Copy=No"));
    // Typed surface name -> UNSUPPORTED (session untouched).
    assert_eq!(
        feed(s, &with_context(text(4, 3, "Wall"), &ctx)).unwrap_err(),
        UNSUPPORTED
    );
    // Host resolves Wall's plane: origin=(0, 2.5, -1), normal=(0, 1, 0) -> y' = 5 - y.
    let wall_plane = ContextRecord {
        origin: [0.0, 2.5, -1.0],
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 0.0, -1.0],
        zaxis: [0.0, 1.0, 0.0],
        ..top(&r)
    };
    let e = feed(s, &with_context(point(5, 3, [0.0, 2.5, -1.0]), &wall_plane)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 10));
    let points = effect_points(s, e.request, e.effect).unwrap();
    let want = columns([
        [ONE, ZERO, ZERO],
        [ZERO, "-0x1.0p+0", ZERO],
        [ZERO, ZERO, ONE],
        [ZERO, "0x1.4000000000000p+2", ZERO],
    ]);
    let bits = |v: &[[f64; 3]]| v.iter().flatten().map(|x| x.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&points), bits(&want));
    let done = resolve(s, &outcome(e.request, e.effect, 3, OUTCOME_APPLIED, "1")).unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Mirrored 1 object(s)")
    );
    nc_session_destroy(s);

    // Degenerate plane normal on INPUT_POINT refuses cleanly without panicking.
    let (s, _) = create_command(12, 3, &ctx);
    feed(s, &with_context(text(1, 3, "Object"), &ctx)).unwrap();
    let bad_plane = ContextRecord {
        zaxis: [0.0, 0.0, 0.0],
        ..top(&r)
    };
    let cancelled = feed(s, &with_context(point(2, 3, [0.0, 0.0, 0.0]), &bad_plane)).unwrap();
    assert_eq!(
        (
            cancelled.transition,
            cancelled.effect,
            cancelled.message.as_str()
        ),
        (4, 0, "Mirror: those points do not define a mirror plane")
    );
    nc_session_destroy(s);
}

// ------------------------------------------------------------------ Circle (#220)
// MEASURED in the Blender host (2026-12-04, commands.py CircleCmd through app_state): the
// prompts below are Python's without the host's sticky "<r>" default, which the host owns
// (it shows it and feeds it as typed text on Enter, as Scale's factor default).
// MEASURED in the reference CAD application (#397): each step lists only its own options.

// The CPlane MEASURED above: origin (1, -2, 0.5), x (0.6, 0.8, 0), y (0, 0, 1).

// ------------------------------------------------------------------ Reserved ABI numbers
// OURS (gate 31): command IDs and effect kinds reserved for families still under review.
// Each is refused until implemented, none collides with a value the header defines, and the
// two tables are strictly increasing and contiguous from the first free value.
#[test]
fn reserved_command_ids_and_effect_kinds_are_refused_and_never_collide() {
    use narwhal_command_core::engine::{CommandId, RESERVED_COMMAND_IDS, RESERVED_EFFECT_KINDS};
    let header = include_str!("../include/command_core.h");
    let defined = |prefix: &str| -> Vec<u32> {
        header
            .lines()
            .filter_map(|l| l.strip_prefix("#define "))
            .filter(|l| l.starts_with(prefix))
            .filter_map(|l| l.split_whitespace().nth(1))
            .filter_map(|v| v.strip_suffix('u').and_then(|v| v.parse().ok()))
            .collect()
    };
    let commands = defined("NC_COMMAND_");
    let effects = defined("NC_EFFECT_");
    // Defined and reserved values together cover 1..=N with no gap and no overlap, so an
    // implemented family keeps its reserved number and nobody can claim a reserved one.
    for (table, used, last) in [
        (RESERVED_COMMAND_IDS, &commands, 306),
        (RESERVED_EFFECT_KINDS, &effects, 306),
    ] {
        let mut all: Vec<u32> = used.clone();
        for &(value, name) in table {
            assert!(
                !used.contains(&value),
                "{name}={value} collides with the header"
            );
            all.push(value);
        }
        all.sort_unstable();
        assert_eq!(all, (1..=last).collect::<Vec<u32>>());
    }
    for &(id, name) in RESERVED_COMMAND_IDS {
        assert_eq!(
            CommandId::from_raw(id),
            None,
            "{name} is reserved, not implemented"
        );
        let mut b = Buffers::new(256);
        let mut r = b.record();
        let result = unsafe { nc_session_create(&config(id, 1), &mut r) };
        assert_eq!(result.status, UNSUPPORTED, "{name} ({id})");
    }
}

// ------------------------------------------------------------------ Boolean (#228, PR #613)
fn create_bool(command: u32, revision: u64, names: &[&str]) -> (SessionHandle, Seen) {
    let refs: Vec<TextRef> = names
        .iter()
        .map(|s| TextRef {
            text: s.as_ptr(),
            len: s.len(),
        })
        .collect();
    let ctx = top(&refs);
    let mut cfg = config(command, revision);
    if !names.is_empty() {
        cfg.context = &ctx;
    }
    let mut b = Buffers::new(512);
    let mut r = b.record();
    let result = unsafe { nc_session_create(&cfg, &mut r) };
    assert_eq!(result.status, OK);
    (result.session, seen(&r, &b))
}

fn feed_enter_with(s: SessionHandle, req: u64, rev: u64, names: &[&str]) -> Result<Seen, i32> {
    let refs: Vec<TextRef> = names
        .iter()
        .map(|n| TextRef {
            text: n.as_ptr(),
            len: n.len(),
        })
        .collect();
    let ctx = top(&refs);
    feed(s, &with_context(input(req, rev, INPUT_ENTER), &ctx))
}

#[test]
fn boolean_union_preselection_typed_dedupe_options_and_outcomes() {
    // 1. Preselection of 2+ solids emits NC_EFFECT_BOOLEAN_UNION (22) at create.
    let (s, first) = create_bool(20, 5, &["Box1", "Box2", "Box1"]);
    assert_eq!(
        (first.transition, first.effect_kind, first.effect_revision),
        (2, 22, 5),
        "BooleanUnion preselection emits NC_EFFECT_BOOLEAN_UNION"
    );
    assert_eq!(first.point, [2.0, 1.0, 0.0], "2 operands, DeleteInput=Yes");
    assert_eq!(
        effect_names(s, 0, first.effect).unwrap(),
        vec!["Box1", "Box2"],
        "operands are deduplicated in order"
    );
    assert_eq!(
        effect_points(s, 0, first.effect).unwrap(),
        vec![[2.0, 1.0, 0.0]]
    );
    let c = claim(s, 0, first.effect, 5).unwrap();
    assert_eq!(
        (c.effect_kind, c.effect_revision, c.point),
        (22, 5, [2.0, 1.0, 0.0])
    );
    // APPLIED requires revision > base and non-empty comma-separated names.
    assert_eq!(
        resolve(s, &outcome(0, first.effect, 5, OUTCOME_APPLIED, "Boolean1")).unwrap_err(),
        MALFORMED
    );
    assert_eq!(
        resolve(s, &outcome(0, first.effect, 6, OUTCOME_APPLIED, "")).unwrap_err(),
        MALFORMED
    );
    let done = resolve(
        s,
        &outcome(0, first.effect, 6, OUTCOME_APPLIED, "Boolean1, Boolean2"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Boolean1, Boolean2")
    );
    nc_session_destroy(s);

    // 2. Empty Enter stays on prompt ("Nothing selected"); toggle DeleteInput=No; typed accumulation.
    let (s, first) = create_bool(20, 10, &[]);
    assert_eq!(first.transition, 1);
    assert_eq!(
        first.prompt,
        "Select surfaces or polysurfaces to union ( DeleteInput=Yes  MergeCoplanarFaces=Yes ):"
    );
    let empty = feed(s, &input(1, 10, INPUT_ENTER)).unwrap();
    assert_eq!(
        (empty.transition, empty.message.as_str()),
        (1, "Nothing selected")
    );
    let toggled = feed(s, &text(2, 10, "DeleteInput")).unwrap();
    assert_eq!(
        (toggled.transition, toggled.message.as_str()),
        (1, "DeleteInput=No")
    );
    assert_eq!(
        toggled.prompt,
        "Select surfaces or polysurfaces to union ( DeleteInput=No  MergeCoplanarFaces=Yes ):"
    );
    let a = feed(s, &text(3, 10, "A")).unwrap();
    assert_eq!(a.message, "A added (1 so far) -- press Enter when done");
    let b = feed(s, &text(4, 10, "B")).unwrap();
    assert_eq!(b.message, "B added (2 so far) -- press Enter when done");
    let eff = feed(s, &input(5, 10, INPUT_ENTER)).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 22));
    assert_eq!(
        eff.point,
        [2.0, 0.0, 0.0],
        "DeleteInput=No carried in effect"
    );
    assert_eq!(effect_names(s, 5, eff.effect).unwrap(), vec!["A", "B"]);
    // FAILED must preserve base revision (atomicity) and surface kernel refusal verbatim.
    assert_eq!(
        resolve(s, &outcome(5, eff.effect, 11, OUTCOME_FAILED, "refused")).unwrap_err(),
        MALFORMED,
        "failed boolean cannot advance revision"
    );
    let failed = resolve(
        s,
        &outcome(
            5,
            eff.effect,
            10,
            OUTCOME_FAILED,
            "Boolean failed: exact boolean refused: operand B has no exact master or recipe -- nothing changed",
        ),
    )
    .unwrap();
    assert_eq!(
        (failed.transition, failed.message.as_str()),
        (
            5,
            "Boolean failed: exact boolean refused: operand B has no exact master or recipe -- nothing changed"
        )
    );
    nc_session_destroy(s);

    // 3. Single operand finishes with count refusal and no effect.
    let (s, r) = create_bool(20, 0, &["OnlyOne"]);
    assert_eq!(
        (r.transition, r.effect, r.message.as_str()),
        (4, 0, "BooleanUnion needs at least two objects (1 given)")
    );
    nc_session_destroy(s);

    // 4. Esc cancels without document mutation.
    let (s, _) = create_bool(20, 0, &[]);
    let esc = feed(s, &input(1, 0, INPUT_CANCEL)).unwrap();
    assert_eq!(
        (esc.transition, esc.effect, esc.message.as_str()),
        (4, 0, "BooleanUnion cancelled")
    );
    nc_session_destroy(s);
}

#[test]
fn boolean_difference_two_sets_options_overlap_and_atomicity() {
    // 1. Preselection fills targets and requests clear_selection before cutters prompt.
    let (s, first) = create_bool(21, 2, &["T1", "T2", "T1"]);
    assert_eq!(first.transition, 1);
    assert_eq!(first.flags, REPLY_CLEAR_SELECTION);
    assert_eq!(
        first.prompt,
        "Select surfaces or polysurfaces to subtract with ( DeleteInput=Yes  DeleteCutters=No ):"
    );

    // 2. DeleteCutters=Yes is refused when DeleteInput=No without mutating DeleteCutters.
    let di_no = feed(s, &text(1, 2, "DeleteInput=No")).unwrap();
    assert_eq!(di_no.message, "DeleteInput=No");
    let refused = feed(s, &text(2, 2, "DeleteCutters=Yes")).unwrap();
    assert_eq!(
        (refused.transition, refused.message.as_str()),
        (
            1,
            "BooleanDifference: DeleteCutters requires DeleteInput=Yes"
        )
    );
    assert_eq!(
        refused.prompt,
        "Select surfaces or polysurfaces to subtract with ( DeleteInput=No  DeleteCutters=No ):",
        "DeleteCutters stays No on refusal"
    );
    // Bare toggle while DeleteInput=No also refuses cleanly.
    let refused2 = feed(s, &text(3, 2, "DeleteCutters")).unwrap();
    assert_eq!(
        refused2.message,
        "BooleanDifference: DeleteCutters requires DeleteInput=Yes"
    );
    // Re-enabling DeleteInput allows DeleteCutters=Yes.
    feed(s, &text(4, 2, "DeleteInput=Yes")).unwrap();
    let dc_yes = feed(s, &text(5, 2, "DeleteCutters")).unwrap();
    assert_eq!(dc_yes.message, "DeleteCutters=Yes");

    // 3. Cutters set strips names already in targets and preserves order.
    let eff = feed_enter_with(s, 6, 2, &["T1", "C1", "C2", "C1"]).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 23));
    assert_eq!(
        eff.point,
        [2.0, 1.0, 1.0],
        "target_count=2, DeleteInput=Yes, DeleteCutters=Yes"
    );
    assert_eq!(
        effect_names(s, 6, eff.effect).unwrap(),
        vec!["T1", "T2", "C1", "C2"]
    );
    let done = resolve(
        s,
        &outcome(6, eff.effect, 3, OUTCOME_APPLIED, "Boolean1, Boolean2"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Boolean1, Boolean2")
    );
    nc_session_destroy(s);

    // 4. Cutters overlapping all targets leaves empty cutter set -> refused without effect.
    let (s, _) = create_bool(21, 0, &["A"]);
    let r = feed_enter_with(s, 1, 0, &["A"]).unwrap();
    assert_eq!(
        (r.transition, r.effect, r.message.as_str()),
        (
            4,
            0,
            "BooleanDifference needs target and cutter sets -- nothing changed"
        )
    );
    nc_session_destroy(s);

    // 5. Setting DeleteCutters=Yes then DeleteInput=No clears effective delete_cutters in payload.
    let (s, _) = create_bool(21, 0, &["A"]);
    feed(s, &text(1, 0, "DeleteCutters=Yes")).unwrap();
    feed(s, &text(2, 0, "DeleteInput=No")).unwrap();
    let eff = feed_enter_with(s, 3, 0, &["B"]).unwrap();
    assert_eq!(
        eff.point,
        [1.0, 0.0, 0.0],
        "DeleteInput=No suppresses DeleteCutters"
    );
    let cancelled = resolve(s, &outcome(3, eff.effect, 0, OUTCOME_CANCELLED, "")).unwrap();
    assert_eq!(
        (cancelled.transition, cancelled.message.as_str()),
        (4, "BooleanDifference cancelled")
    );
    nc_session_destroy(s);
}

#[test]
fn boolean_intersection_two_sets_dedupe_and_refusals() {
    let (s, first) = create_bool(22, 4, &["A"]);
    assert_eq!(first.transition, 1);
    assert_eq!(first.flags, REPLY_CLEAR_SELECTION);
    assert_eq!(
        first.prompt,
        "Select second set of surfaces or polysurfaces. Press Enter to find the common \
         intersection of a single set ( DeleteInput=Yes ):"
    );
    // Repeating the same object in set 2 leaves only 1 deduplicated operand -> refused.
    let refused = feed_enter_with(s, 1, 4, &["A"]).unwrap();
    assert_eq!(
        (refused.transition, refused.effect, refused.message.as_str()),
        (
            4,
            0,
            "BooleanIntersection needs at least two objects (1 given)"
        )
    );
    nc_session_destroy(s);

    // Distinct second set emits NC_EFFECT_BOOLEAN_INTERSECTION (24).
    let (s, _) = create_bool(22, 4, &["A"]);
    feed(s, &text(1, 4, "DeleteInput=No")).unwrap();
    let eff = feed_enter_with(s, 2, 4, &["B", "A", "C"]).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 24));
    assert_eq!(eff.point, [3.0, 0.0, 0.0]);
    assert_eq!(effect_names(s, 2, eff.effect).unwrap(), vec!["A", "B", "C"]);
    let done = resolve(s, &outcome(2, eff.effect, 5, OUTCOME_APPLIED, "Boolean1")).unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Boolean1")
    );
    nc_session_destroy(s);
}

/// DOCUMENTED (command help): one set of intersecting objects, then Enter at the second
/// prompt, intersects that set; a single object still waits for a second set.
#[test]
fn boolean_intersection_single_set_enter_intersects_its_members() {
    let (s, first) = create_bool(22, 4, &["A", "B", "A"]);
    assert_eq!(first.transition, 1);
    let eff = feed_enter_with(s, 1, 4, &[]).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 24));
    assert_eq!(effect_names(s, 1, eff.effect).unwrap(), vec!["A", "B"]);
    nc_session_destroy(s);

    let (s, _) = create_bool(22, 4, &["A"]);
    let stay = feed_enter_with(s, 1, 4, &[]).unwrap();
    assert_eq!(
        (stay.transition, stay.effect, stay.message.as_str()),
        (1, 0, "Nothing selected")
    );
    nc_session_destroy(s);
}

fn box_session(revision: u64) -> SessionHandle {
    let (s, first) = create_command(14, revision, ptr::null());
    assert_eq!(
        (first.transition, first.prompt.as_str()),
        (
            1,
            "First corner of base ( Diagonal  Cube  3Point  EdgeMidpoint  Vertical  Center ):"
        )
    );
    s
}

fn text_cursor(request: u64, revision: u64, s: &str, cursor: [f64; 3]) -> InputRecord {
    InputRecord {
        point: cursor,
        text: if s.is_empty() {
            ptr::null()
        } else {
            s.as_ptr()
        },
        text_len: s.len(),
        ..input(request, revision, INPUT_TEXT_CURSOR)
    }
}

#[test]
fn box_two_corners_and_height_then_claim_and_resolve() {
    let s = box_session(5);
    let r1 = feed(s, &text(1, 5, "1,2,0")).unwrap();
    assert_eq!(
        (r1.transition, r1.prompt.as_str(), r1.message.as_str()),
        (1, "Other corner of base or length:", "")
    );
    let r2 = feed(s, &text(2, 5, "4,7,0")).unwrap();
    assert_eq!(
        (r2.transition, r2.prompt.as_str(), r2.message.as_str()),
        (1, "Height. Press Enter to use width:", "")
    );
    let pending = feed(s, &text(3, 5, "6")).unwrap();
    assert_eq!(
        (
            pending.transition,
            pending.effect_kind,
            pending.effect_revision,
            pending.point
        ),
        (2, 15, 5, [1.0, 2.0, 0.0])
    );
    let pts = effect_points(s, 3, pending.effect).unwrap();
    assert_eq!(
        pts,
        vec![
            [1.0, 2.0, 0.0],
            [4.0, 7.0, 0.0],
            [6.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
        ]
    );
    let c = claim(s, 3, pending.effect, 5).unwrap();
    assert_eq!(
        (c.effect_kind, c.effect_revision, c.point),
        (15, 5, [1.0, 2.0, 0.0])
    );
    let done = resolve(s, &outcome(3, pending.effect, 6, OUTCOME_APPLIED, "Box1")).unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Box1")
    );
    assert_eq!(effect_points(s, 3, pending.effect).err(), Some(DUPLICATE));
    nc_session_destroy(s);

    // Viewport picks (INPUT_POINT) for both corners and height.
    let s = box_session(0);
    feed(s, &point(1, 0, [0.0, 0.0, 0.0])).unwrap();
    let r2 = feed(s, &point(2, 0, [3.0, 5.0, 0.0])).unwrap();
    assert_eq!(r2.prompt, "Height. Press Enter to use width:");
    let e = feed(s, &point(3, 0, [3.0, 5.0, 4.0])).unwrap();
    assert_eq!(e.transition, 2);
    let pts = effect_points(s, 3, e.effect).unwrap();
    assert_eq!(
        &pts[..3],
        &[[0.0, 0.0, 0.0], [3.0, 5.0, 0.0], [4.0, 0.0, 0.0]]
    );
    nc_session_destroy(s);
}

#[test]
fn box_typed_length_enter_width_enter_height_and_10x4_enter_height() {
    // Typed length 10, Enter at width (-> 10x10), Enter at height (-> height 10).
    let s = box_session(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let r2 = feed(s, &text(2, 0, "10")).unwrap();
    assert_eq!(
        (r2.transition, r2.prompt.as_str()),
        (1, "Width. Press Enter to use length:")
    );
    let r3 = feed(s, &input(3, 0, INPUT_ENTER)).unwrap();
    assert_eq!(
        (r3.transition, r3.prompt.as_str()),
        (1, "Height. Press Enter to use width:")
    );
    let e = feed(s, &input(4, 0, INPUT_ENTER)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 15));
    let pts = effect_points(s, 4, e.effect).unwrap();
    assert_eq!(
        &pts[..3],
        &[[0.0, 0.0, 0.0], [10.0, 10.0, 0.0], [10.0, 0.0, 0.0]]
    );
    nc_session_destroy(s);

    // 10x4 base (typed length 10, width 4): Enter at height MUST use width (4), NOT length (10).
    let s = box_session(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    feed(s, &text(2, 0, "10")).unwrap();
    feed(s, &text(3, 0, "4")).unwrap();
    let e = feed(s, &input(4, 0, INPUT_ENTER)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 15));
    let pts = effect_points(s, 4, e.effect).unwrap();
    assert_eq!(
        &pts[..3],
        &[[0.0, 0.0, 0.0], [10.0, 4.0, 0.0], [4.0, 0.0, 0.0]],
        "Enter at height uses width (4), not length (10)"
    );
    nc_session_destroy(s);

    // 10x4 base (two picked corners): Enter at height MUST use width (4), NOT length (10).
    let s = box_session(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    feed(s, &text(2, 0, "10,4,0")).unwrap();
    let e = feed(s, &text(3, 0, "")).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 15));
    let pts = effect_points(s, 3, e.effect).unwrap();
    assert_eq!(
        &pts[..3],
        &[[0.0, 0.0, 0.0], [10.0, 4.0, 0.0], [4.0, 0.0, 0.0]]
    );
    nc_session_destroy(s);
}

#[test]
fn box_negative_cursor_side_directs_typed_length_and_width() {
    // Cursor on -x side of corner 1 (5, 5, 0) -> length grows toward -x (-10 -> x = -5).
    // Cursor on -y side of corner 1 (5, 5, 0) -> Enter at width grows toward -y (-10 -> y = -5).
    let s = box_session(0);
    feed(s, &text(1, 0, "5,5,0")).unwrap();
    let r2 = feed(s, &text_cursor(2, 0, "10", [2.0, 5.0, 0.0])).unwrap();
    assert_eq!(r2.prompt, "Width. Press Enter to use length:");
    let r3 = feed(s, &text_cursor(3, 0, "", [2.0, 1.0, 0.0])).unwrap();
    assert_eq!(r3.prompt, "Height. Press Enter to use width:");
    let e = feed(s, &text(4, 0, "3")).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 15));
    let pts = effect_points(s, 4, e.effect).unwrap();
    assert_eq!(
        &pts[..3],
        &[[5.0, 5.0, 0.0], [-5.0, -5.0, 0.0], [3.0, 0.0, 0.0]]
    );
    nc_session_destroy(s);

    // Non-finite cursor is refused as MALFORMED without changing session state.
    let s = box_session(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    assert_eq!(
        feed(s, &text_cursor(2, 0, "10", [f64::NAN, 0.0, 0.0])).err(),
        Some(MALFORMED)
    );
    let r2 = feed(s, &text(2, 0, "10")).unwrap();
    assert_eq!(r2.prompt, "Width. Press Enter to use length:");
    nc_session_destroy(s);
}

#[test]
fn box_refusals_zero_height_zero_area_zero_dims_and_non_finite() {
    // Zero height refused (ends command, no effect).
    for bad_h in ["0", "-3"] {
        let s = box_session(0);
        feed(s, &text(1, 0, "0,0,0")).unwrap();
        feed(s, &text(2, 0, "3,4,0")).unwrap();
        let r = feed(s, &text(3, 0, bad_h)).unwrap();
        assert_eq!(
            (r.transition, r.effect_kind, r.message.as_str()),
            (4, 0, "Height must be positive"),
            "height {bad_h}"
        );
        nc_session_destroy(s);
    }

    // Zero area refused (ends command, no effect).
    let s = box_session(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    feed(s, &text(2, 0, "5,0,0")).unwrap();
    let r = feed(s, &text(3, 0, "2")).unwrap();
    assert_eq!(
        (r.transition, r.effect_kind, r.message.as_str()),
        (
            4,
            0,
            "Box: the two corners must differ in both directions -- that rectangle would have no area"
        )
    );
    nc_session_destroy(s);

    // Positive-height refusal precedes zero-area refusal (MEASURED BoxCmd.execute order).
    let s = box_session(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    feed(s, &text(2, 0, "5,0,0")).unwrap();
    let r = feed(s, &text(3, 0, "0")).unwrap();
    assert_eq!(
        (r.transition, r.effect_kind, r.message.as_str()),
        (4, 0, "Height must be positive")
    );
    nc_session_destroy(s);

    // Zero length and zero width re-prompt on the same step.
    let s = box_session(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let r = feed(s, &text(2, 0, "0")).unwrap();
    assert_eq!(
        (r.transition, r.prompt.as_str(), r.message.as_str()),
        (
            1,
            "Other corner of base or length:",
            "Box: the length must not be zero"
        )
    );
    feed(s, &text(3, 0, "5")).unwrap();
    let r = feed(s, &text(4, 0, "0")).unwrap();
    assert_eq!(
        (r.transition, r.prompt.as_str(), r.message.as_str()),
        (
            1,
            "Width. Press Enter to use length:",
            "Box: the width must not be zero"
        )
    );
    nc_session_destroy(s);

    // Non-finite corners/height/plane are refused, never published.
    let s = box_session(0);
    feed(s, &point(1, 0, [1e308, 0.0, 0.0])).unwrap();
    feed(s, &text(2, 0, "1e308")).unwrap();
    feed(s, &text(3, 0, "4")).unwrap();
    let r = feed(s, &text(4, 0, "2")).unwrap();
    assert_eq!(
        (r.transition, r.effect_kind, r.message.as_str()),
        (4, 0, "Box: the box is not finite")
    );
    nc_session_destroy(s);
}

#[test]
fn box_escape_and_enter_cancel_midway_with_no_effect_and_cplane_read_at_height() {
    // Esc mid-way at every step leaves no effect.
    for steps in [
        vec![],
        vec!["0,0,0"],
        vec!["0,0,0", "10"],
        vec!["0,0,0", "10", "4"],
    ] {
        let s = box_session(0);
        let mut req = 1u64;
        for line in &steps {
            feed(s, &text(req, 0, line)).unwrap();
            req += 1;
        }
        let cancelled = feed(s, &input(req, 0, INPUT_CANCEL)).unwrap();
        assert_eq!(
            (
                cancelled.transition,
                cancelled.effect_kind,
                cancelled.message.as_str()
            ),
            (4, 0, "Box cancelled"),
            "cancel after {steps:?}"
        );
        nc_session_destroy(s);
    }

    // Enter at first corner or other corner cancels.
    let s = box_session(0);
    let r = feed(s, &input(1, 0, INPUT_ENTER)).unwrap();
    assert_eq!((r.transition, r.message.as_str()), (4, "Box cancelled"));
    nc_session_destroy(s);

    let s = box_session(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let r = feed(s, &input(2, 0, INPUT_ENTER)).unwrap();
    assert_eq!((r.transition, r.message.as_str()), (4, "Box cancelled"));
    nc_session_destroy(s);

    // Active CPlane is read when the height arrives.
    let front_ctx = front("Millimeters", &[]);
    let s = box_session(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    feed(s, &text(2, 0, "10")).unwrap();
    feed(s, &text(3, 0, "4")).unwrap();
    let e = feed(s, &with_context(input(4, 0, INPUT_ENTER), &front_ctx)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 15));
    let pts = effect_points(s, 4, e.effect).unwrap();
    // On Front (x=(1,0,0), y=(0,0,1), z=(0,-1,0), origin=(0,4,0)):
    // c2 = (0,0,0) + 10*(1,0,0) + 4*(0,0,1) = (10, 0, 4), width along Front y = 4.
    assert_eq!(pts[0], [0.0, 0.0, 0.0]);
    assert_eq!(pts[1], [10.0, 0.0, 4.0]);
    assert_eq!(pts[2], [4.0, 0.0, 0.0]);
    assert_eq!(pts[3], [0.0, 4.0, 0.0]);
    assert_eq!(pts[4], [1.0, 0.0, 0.0]);
    assert_eq!(pts[5], [0.0, 0.0, 1.0]);
    assert_eq!(pts[6], [0.0, -1.0, 0.0]);
    nc_session_destroy(s);
}

// ------------------------------------------------------------------ Cylinder (#488)
// MEASURED (research_all_13 #035, research_preview_14 P03):
// base -> radius/Diameter -> end height, first-use sticky defaults <1.000>/<5.000>
// accepted by Enter (and host-supplied per-session sticky defaults via
// nc_session_set_cylinder_sticky), Diameter toggle (halving typed value), positive check,
// Esc cancel, native Circumference/Area (#222), and host hand-off for construction modes.

fn cylinder(revision: u64) -> SessionHandle {
    let (s, first) = create_command(15, revision, ptr::null());
    assert_eq!(first.transition, 1);
    assert!(
        first
            .prompt
            .starts_with("Base of cylinder ( DirectionConstraint=Vertical  Solid=Yes "),
        "{}",
        first.prompt
    );
    s
}

#[test]
fn cylinder_radius_and_diameter_produce_the_same_effect() {
    // Base (0,0,0), radius 5, end height 10 -> r=5, h=10.
    let s = cylinder(0);
    let r1 = feed(s, &text(1, 0, "0,0,0")).unwrap();
    assert!(
        r1.prompt.starts_with("Radius <1.000> ( Diameter "),
        "{}",
        r1.prompt
    );
    let r2 = feed(s, &text(2, 0, "5")).unwrap();
    assert!(
        r2.prompt.starts_with("End of cylinder <5.000> ( Diameter "),
        "{}",
        r2.prompt
    );
    let e = feed(s, &text(3, 0, "10")).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 16));
    assert_eq!(e.point, [0.0, 0.0, 0.0]);
    let pts_r = effect_points(s, 3, e.effect).unwrap();
    assert_eq!(
        pts_r,
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [5.0, 10.0, 0.0],
        ]
    );
    let done = resolve(s, &outcome(3, e.effect, 1, OUTCOME_APPLIED, "Cylinder1")).unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Cylinder1")
    );
    nc_session_destroy(s);

    // Typed Diameter 10 produces the exact same r=5, h=10 effect; host-supplied sticky (5, 10)
    // is shown at Radius and End prompts (suppressed in Diameter mode).
    let s = cylinder(1);
    assert_eq!(nc_session_set_cylinder_sticky(s, 5.0, 10.0), OK);
    let r1 = feed(s, &text(1, 1, "0,0,0")).unwrap();
    assert!(
        r1.prompt.starts_with("Radius <5.000> ( Diameter "),
        "host-supplied sticky radius: {}",
        r1.prompt
    );
    let d_toggle = feed(s, &text(2, 1, "Diameter")).unwrap();
    assert_eq!(
        d_toggle.message,
        "Cylinder: size mode is now diameter -- type a diameter value at the next prompt."
    );
    assert!(
        d_toggle.prompt.starts_with("Diameter ( Radius "),
        "Diameter mode suppresses sticky <...> and swaps option to Radius: {}",
        d_toggle.prompt
    );
    // Toggle back to Radius and back to Diameter to prove both directions work.
    let back = feed(s, &text(3, 1, "r")).unwrap();
    assert_eq!(
        back.message,
        "Cylinder: size mode is now radius -- type a radius value at the next prompt."
    );
    assert!(
        back.prompt.starts_with("Radius <5.000> ( Diameter "),
        "{}",
        back.prompt
    );
    let d_again = feed(s, &text(4, 1, "d")).unwrap();
    assert!(
        d_again.prompt.starts_with("Diameter ( Radius "),
        "{}",
        d_again.prompt
    );
    let r2 = feed(s, &text(5, 1, "10")).unwrap();
    assert!(
        r2.prompt.starts_with("End of cylinder <10.000> ( Radius "),
        "{}",
        r2.prompt
    );
    let e = feed(s, &text(6, 1, "10")).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 16));
    let pts_d = effect_points(s, 6, e.effect).unwrap();
    assert_eq!(
        pts_d, pts_r,
        "diameter 10 must produce the same effect as radius 5"
    );
    let done = resolve(s, &outcome(6, e.effect, 2, OUTCOME_APPLIED, "Cylinder2")).unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Cylinder2")
    );
    nc_session_destroy(s);
}

#[test]
fn cylinder_circumference_and_area_size_modes_compute_exact_radius() {
    // #222 (ported onto #488's engine): Circumference and Area are native size modes.
    // MEASURED `SizeStepMixin`: the size step reads "Circumference:" / "Area:", the typed
    // value converts with r = C / 2pi and r = sqrt(A / pi) (base-circle area), and the option
    // list keeps offering `Diameter` (only diameter mode swaps it to `Radius`).
    // Typing 10 separates the two formulas: 10 / 2pi and sqrt(10 / pi), worked out by hand to
    // 16 digits. (4pi gives r = 2 under both, so it cannot tell them apart.)
    for (mode, label, typed, expected_r) in [
        (
            "Circumference",
            "circumference",
            "10",
            1.591_549_430_918_953_3,
        ),
        ("Area", "area", "10", 1.784_124_116_152_771_2),
    ] {
        let s = cylinder(0);
        feed(s, &text(1, 0, "0,0,0")).unwrap();
        let r = feed(s, &text(2, 0, mode)).unwrap();
        assert_eq!(r.transition, 1, "{mode}");
        assert_eq!(
            r.message,
            format!(
                "Cylinder: size mode is now {label} -- type a {label} value at the next prompt."
            )
        );
        assert!(
            r.prompt.starts_with(&format!("{mode} ( Diameter ")),
            "{mode} label, no sticky default, Diameter still offered: {}",
            r.prompt
        );
        feed(s, &text(3, 0, typed)).unwrap();
        let eff = feed(s, &text(4, 0, "5")).unwrap();
        assert_eq!((eff.transition, eff.effect_kind), (2, 16), "{mode}");
        let dims = effect_points(s, 4, eff.effect).unwrap()[3];
        assert!(
            (dims[0] - expected_r).abs() < 1e-12,
            "{mode}: got {}",
            dims[0]
        );
        assert_eq!(dims[1], 5.0);
        nc_session_destroy(s);
    }

    // MEASURED `_StickySizeMixin._sticky_on`: a replaced size label shows no sticky default,
    // so Enter at a Circumference/Area step behaves exactly as Enter at the Diameter step.
    let enter_at = |mode: &str| {
        let s = cylinder(0);
        feed(s, &text(1, 0, "0,0,0")).unwrap();
        feed(s, &text(2, 0, mode)).unwrap();
        let r = feed(s, &text(3, 0, "")).unwrap();
        nc_session_destroy(s);
        (r.transition, r.effect_kind, r.message)
    };
    let diameter = enter_at("Diameter");
    assert_eq!(enter_at("Circumference"), diameter);
    assert_eq!(enter_at("Area"), diameter);

    // Diameter -> Area: leaving diameter restores the Diameter option; a zero area is
    // refused like any non-positive size.
    let s2 = cylinder(0);
    feed(s2, &text(1, 0, "0,0,0")).unwrap();
    let d = feed(s2, &text(2, 0, "Diameter")).unwrap();
    assert!(d.prompt.starts_with("Diameter ( Radius "), "{}", d.prompt);
    let a = feed(s2, &text(3, 0, "Area")).unwrap();
    assert!(a.prompt.starts_with("Area ( Diameter "), "{}", a.prompt);
    feed(s2, &text(4, 0, "0")).unwrap();
    let zero = feed(s2, &text(5, 0, "5")).unwrap();
    assert_eq!(
        (zero.transition, zero.message.as_str()),
        (4, "Radius and height must be positive")
    );
    nc_session_destroy(s2);
}

#[test]
fn cylinder_per_session_sticky_has_no_global_state_and_validates_contract() {
    // Two concurrent Cylinder sessions carry independent sticky defaults (proving no global).
    let s1 = cylinder(0);
    let s2 = cylinder(0);
    assert_eq!(nc_session_set_cylinder_sticky(s1, 3.0, 7.0), OK);
    assert_eq!(nc_session_set_cylinder_sticky(s2, 7.0, 12.0), OK);

    // Invalid values are refused without mutating the session's sticky defaults.
    for (r, h) in [
        (0.0, 5.0),
        (-1.0, 5.0),
        (f64::NAN, 5.0),
        (f64::INFINITY, 5.0),
        (1.0, 0.0),
        (1.0, -2.0),
        (1.0, f64::NAN),
    ] {
        assert_eq!(nc_session_set_cylinder_sticky(s1, r, h), MALFORMED);
    }

    // Non-Cylinder session returns UNSUPPORTED.
    let (circle, _) = create_command(13, 0, ptr::null());
    assert_eq!(
        nc_session_set_cylinder_sticky(circle, 2.0, 4.0),
        UNSUPPORTED
    );
    nc_session_destroy(circle);

    // s1 uses (3.0, 7.0) on Enter; s2 uses (7.0, 12.0) on Enter.
    let r1 = feed(s1, &text(1, 0, "1,2,3")).unwrap();
    assert!(r1.prompt.starts_with("Radius <3.000>"), "{}", r1.prompt);
    let r2 = feed(s1, &input(2, 0, INPUT_ENTER)).unwrap();
    assert!(
        r2.prompt.starts_with("End of cylinder <7.000>"),
        "{}",
        r2.prompt
    );
    let e1 = feed(s1, &text(3, 0, "  ")).unwrap();
    assert_eq!((e1.transition, e1.effect_kind), (2, 16));
    assert_eq!(
        effect_points(s1, 3, e1.effect).unwrap(),
        vec![
            [1.0, 2.0, 3.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [3.0, 7.0, 0.0],
        ]
    );
    // While an effect is pending -> BUSY; after resolve -> CLOSED; after destroy -> STALE.
    assert_eq!(nc_session_set_cylinder_sticky(s1, 2.0, 2.0), BUSY);
    resolve(s1, &outcome(3, e1.effect, 1, OUTCOME_APPLIED, "Cylinder1")).unwrap();
    assert_eq!(nc_session_set_cylinder_sticky(s1, 2.0, 2.0), CLOSED);
    nc_session_destroy(s1);
    assert_eq!(nc_session_set_cylinder_sticky(s1, 2.0, 2.0), STALE);

    // s2 was untouched by s1's completion (no process-global mutation).
    let r1 = feed(s2, &text(1, 0, "0,0,0")).unwrap();
    assert!(r1.prompt.starts_with("Radius <7.000>"), "{}", r1.prompt);
    let r2 = feed(s2, &input(2, 0, INPUT_ENTER)).unwrap();
    assert!(
        r2.prompt.starts_with("End of cylinder <12.000>"),
        "{}",
        r2.prompt
    );
    let e2 = feed(s2, &input(3, 0, INPUT_ENTER)).unwrap();
    assert_eq!(
        effect_points(s2, 3, e2.effect).unwrap()[3],
        [7.0, 12.0, 0.0]
    );
    nc_session_destroy(s2);

    // A fresh session without set_cylinder_sticky starts at first-use defaults (1.0, 5.0).
    let s3 = cylinder(0);
    let r1 = feed(s3, &text(1, 0, "0,0,0")).unwrap();
    assert!(r1.prompt.starts_with("Radius <1.000>"), "{}", r1.prompt);
    nc_session_destroy(s3);
}

#[test]
fn cylinder_zero_or_negative_dimensions_refused_and_escape_cancels_cleanly() {
    for (rad, h) in [("0", "10"), ("-2", "10"), ("5", "0"), ("5", "-4")] {
        let s = cylinder(0);
        feed(s, &text(1, 0, "0,0,0")).unwrap();
        feed(s, &text(2, 0, rad)).unwrap();
        let r = feed(s, &text(3, 0, h)).unwrap();
        assert_eq!(
            (r.transition, r.effect, r.message.as_str()),
            (4, 0, "Radius and height must be positive"),
            "rad={rad} h={h}"
        );
        assert_eq!(feed(s, &text(4, 0, "1")).err(), Some(CLOSED));
        nc_session_destroy(s);
    }

    // Esc at any step cancels with no effect.
    for step in 0..3 {
        let s = cylinder(0);
        if step >= 1 {
            feed(s, &text(1, 0, "0,0,0")).unwrap();
        }
        if step >= 2 {
            feed(s, &text(2, 0, "9")).unwrap();
        }
        let esc = feed(s, &input((step + 1) as u64, 0, INPUT_CANCEL)).unwrap();
        assert_eq!(
            (esc.transition, esc.effect, esc.message.as_str()),
            (4, 0, "Cylinder cancelled")
        );
        nc_session_destroy(s);
    }

    // Enter at Base cancels; Enter in Diameter mode cancels (no sticky default in Diameter).
    let s = cylinder(0);
    let r = feed(s, &input(1, 0, INPUT_ENTER)).unwrap();
    assert_eq!(
        (r.transition, r.message.as_str()),
        (4, "Cylinder cancelled")
    );
    nc_session_destroy(s);

    let s = cylinder(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    feed(s, &text(2, 0, "Diameter")).unwrap();
    let r = feed(s, &input(3, 0, INPUT_ENTER)).unwrap();
    assert_eq!(
        (r.transition, r.message.as_str()),
        (4, "Cylinder cancelled")
    );
    nc_session_destroy(s);
}

#[test]
fn cylinder_picked_end_point_cplane_frame_and_host_mode_handoff() {
    // Picked radius point and picked end point on a tilted CPlane.
    let ctx = tilted();
    let s = cylinder(0);
    feed(s, &with_context(point(1, 0, [1.0, 2.0, 3.0]), &ctx)).unwrap();
    feed(s, &with_context(point(2, 0, [4.0, 6.0, 3.0]), &ctx)).unwrap(); // dist = 5
    let e = feed(s, &with_context(point(3, 0, [1.0, 2.0, 13.0]), &ctx)).unwrap(); // dist = 10
    assert_eq!((e.transition, e.effect_kind), (2, 16));
    assert_eq!(
        effect_points(s, 3, e.effect).unwrap(),
        vec![
            [1.0, 2.0, 3.0],
            [0.6, 0.8, 0.0],
            [0.0, 0.0, 1.0],
            [5.0, 10.0, 0.0],
        ]
    );
    nc_session_destroy(s);

    // Construction modes hand off via UNSUPPORTED without mutating state (every size mode,
    // Circumference/Area included, is native since #222).
    for opt in ["Vertical", "AroundCurve", "2Point", "3Point", "FitPoints"] {
        let s = cylinder(0);
        assert_eq!(
            feed(s, &text(1, 0, opt)).err(),
            Some(UNSUPPORTED),
            "{opt} should hand off to host"
        );
        // State unchanged: same request id 1 still accepted for base point.
        let r = feed(s, &text(1, 0, "0,0,0")).unwrap();
        assert_eq!(r.transition, 1);
        nc_session_destroy(s);
    }

    // Unbuilt options Tangent and ProjectOsnap refuse natively by name.
    let s = cylinder(0);
    for unbuilt in ["Tangent", "ProjectOsnap"] {
        let r = feed(
            s,
            &text(if unbuilt == "Tangent" { 1 } else { 2 }, 0, unbuilt),
        )
        .unwrap();
        assert_eq!(r.transition, 1);
        assert_eq!(
            r.message,
            format!("Cylinder: the {unbuilt} option is not implemented yet")
        );
    }
    nc_session_destroy(s);
}

// ------------------------------------------------------------------ Ellipse (#323)
const ELLIPSE_OPTIONS: &str = "( Deformable  Vertical  Corner  Diameter  FromFoci  AroundCurve ):";

fn ellipse_prompt(base: &str) -> String {
    format!("{base} {ELLIPSE_OPTIONS}")
}

fn ellipse_session(revision: u64) -> SessionHandle {
    let (s, first) = create_command(17, revision, ptr::null());
    assert_eq!(
        (first.transition, first.prompt),
        (1, ellipse_prompt("Ellipse center"))
    );
    s
}

fn collected_points(s: SessionHandle) -> Result<Vec<[f64; 3]>, i32> {
    let mut buf = [[0.0; 3]; 8];
    let mut rec = PointsRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<PointsRecord>() as u32,
        request: 0,
        effect: 0,
        count: 0,
        reserved: 0,
        points: buf.as_mut_ptr(),
        points_capacity: buf.len(),
    };
    let status = unsafe { nc_session_preview_points(s, &mut rec) };
    if status != OK {
        return Err(status);
    }
    Ok(buf[..rec.count as usize].to_vec())
}

fn approx3(got: [f64; 3], want: [f64; 3]) {
    for i in 0..3 {
        assert!(
            (got[i] - want[i]).abs() < 1e-11,
            "coord {i}: got {} want {}",
            got[i],
            want[i]
        );
    }
}

#[test]
fn ellipse_default_trace_perpendicular_axis_and_acknowledged_effect() {
    let s = ellipse_session(4);
    assert_eq!(collected_points(s).unwrap(), Vec::<[f64; 3]>::new());

    let r1 = feed(s, &text(1, 4, "1,1,0")).unwrap();
    assert_eq!(
        (r1.transition, r1.prompt, r1.message.as_str()),
        (1, "End of first axis ( Corner ):".to_string(), "")
    );
    assert_eq!(collected_points(s).unwrap(), vec![[1.0, 1.0, 0.0]]);

    let r2 = feed(s, &text(2, 4, "4,1,0")).unwrap();
    assert_eq!(
        (r2.transition, r2.prompt, r2.message.as_str()),
        (1, "End of second axis:".to_string(), "")
    );
    assert_eq!(
        collected_points(s).unwrap(),
        vec![[1.0, 1.0, 0.0], [4.0, 1.0, 0.0]]
    );

    // Off-perpendicular pick (2,5,0): offset from first axis (1,1,0)->(4,1,0) is (0,4,0),
    // so second axis end projects to (1,5,0) with a=3, b=4.
    let pending = feed(s, &text(3, 4, "2,5,0")).unwrap();
    assert_eq!(
        (
            pending.transition,
            pending.effect_kind,
            pending.effect_revision
        ),
        (2, 18, 4),
        "NC_EFFECT_CREATE_ELLIPSE at bound revision"
    );
    assert_eq!(pending.point, [1.0, 1.0, 0.0]);
    assert_eq!(pending.message, "");

    let pts = effect_points(s, 3, pending.effect).unwrap();
    assert_eq!(pts.len(), 3);
    approx3(pts[0], [1.0, 1.0, 0.0]);
    approx3(pts[1], [4.0, 1.0, 0.0]);
    approx3(pts[2], [1.0, 5.0, 0.0]);

    let c = claim(s, 3, pending.effect, 4).unwrap();
    assert_eq!(
        (c.effect_kind, c.effect_revision, c.point),
        (18, 4, [1.0, 1.0, 0.0])
    );

    // Revision must advance and display name must be non-empty.
    assert_eq!(
        resolve(
            s,
            &outcome(3, pending.effect, 4, OUTCOME_APPLIED, "Ellipse1")
        )
        .unwrap_err(),
        MALFORMED
    );
    assert_eq!(
        resolve(s, &outcome(3, pending.effect, 5, OUTCOME_APPLIED, "")).unwrap_err(),
        MALFORMED
    );
    let done = resolve(
        s,
        &outcome(3, pending.effect, 5, OUTCOME_APPLIED, "Ellipse1"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Ellipse1 (a=3, b=4)")
    );
    assert_eq!(feed(s, &text(4, 5, "0,0,0")).err(), Some(CLOSED));
    nc_session_destroy(s);

    // FAILED outcome reports reason without advancing revision.
    let s = ellipse_session(2);
    feed(s, &text(1, 2, "0,0,0")).unwrap();
    feed(s, &text(2, 2, "3,0,0")).unwrap();
    let e = feed(s, &text(3, 2, "0,2,0")).unwrap();
    let failed = resolve(s, &outcome(3, e.effect, 2, OUTCOME_FAILED, "disk full")).unwrap();
    assert_eq!(
        (failed.transition, failed.message.as_str()),
        (5, "Error: disk full")
    );
    nc_session_destroy(s);
}

#[test]
fn ellipse_options_toggles_invalid_retry_and_enter_escape_cancel() {
    let s = ellipse_session(0);
    // Deformable is refused by name and stays No (BH-0008); MarkFoci toggles.
    let r = feed(s, &text(1, 0, "Deformable")).unwrap();
    assert_eq!(
        (r.transition, r.message.as_str()),
        (1, "Ellipse: the Deformable option is not implemented yet")
    );
    assert!(!r.prompt.contains("Deformable=Yes"));
    let r = feed(s, &text(2, 0, "MarkFoci")).unwrap();
    assert_eq!((r.transition, r.message.as_str()), (1, "MarkFoci=Yes"));
    // MarkFoci is listed only in FromFoci (ellipse_steps.rs).
    assert!(!r.prompt.contains("MarkFoci"));

    // Invalid input re-prompts without advancing
    let bad = feed(s, &text(3, 0, "not_a_point")).unwrap();
    assert_eq!(bad.transition, 1);
    assert!(!bad.message.is_empty());
    assert!(bad.prompt.starts_with("Ellipse center "));
    assert_eq!(collected_points(s).unwrap().len(), 0);

    // Enter cancels cleanly without an effect
    let cancelled = feed(s, &input(4, 0, INPUT_ENTER)).unwrap();
    assert_eq!(
        (cancelled.transition, cancelled.message.as_str()),
        (4, "Ellipse cancelled")
    );
    nc_session_destroy(s);

    // Escape cancels mid-command after collecting points, with no effect
    let s = ellipse_session(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    feed(s, &text(2, 0, "5,0,0")).unwrap();
    let esc = feed(s, &input(3, 0, INPUT_CANCEL)).unwrap();
    assert_eq!(
        (esc.transition, esc.message.as_str()),
        (4, "Ellipse cancelled")
    );
    nc_session_destroy(s);
}

#[test]
fn ellipse_corner_mode_on_non_world_cplane_and_refusals() {
    let ctx = tilted();
    let (s, _) = create_command(17, 1, &ctx);
    let r = feed(
        s,
        &InputRecord {
            context: &ctx,
            ..text(1, 1, "Corner")
        },
    )
    .unwrap();
    assert_eq!(
        (r.transition, r.message.as_str(), r.prompt),
        (
            1,
            "Ellipse: Corner mode -- pick two opposite corners",
            ellipse_prompt("First corner")
        )
    );
    let r1 = feed(
        s,
        &InputRecord {
            context: &ctx,
            ..text(2, 1, "0,0,0")
        },
    )
    .unwrap();
    assert_eq!((r1.transition, r1.prompt), (1, "Other corner:".to_string()));

    // Mode switch after first point is refused natively and stays at Other corner
    let late = feed(
        s,
        &InputRecord {
            context: &ctx,
            ..text(3, 1, "Diameter")
        },
    )
    .unwrap();
    assert_eq!(
        (late.transition, late.message.as_str(), late.prompt),
        (
            1,
            "Ellipse: Diameter is chosen before the first point",
            "Other corner:".to_string()
        )
    );

    // Second corner at CPlane (6, 4, 0) -> center (3, 2, 0), a1 (6, 2, 0), a2 (3, 4, 0) in tilted CPlane.
    // tilted: origin (1, -2, 0.5), x (0.6, 0.8, 0), y (0, 0, 1).
    let e = feed(
        s,
        &InputRecord {
            context: &ctx,
            ..text(4, 1, "6,4,0")
        },
    )
    .unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 18));
    let pts = effect_points(s, 4, e.effect).unwrap();
    assert_eq!(pts.len(), 3);
    approx3(pts[0], [1.0 + 3.0 * 0.6, -2.0 + 3.0 * 0.8, 0.5 + 2.0]);
    approx3(pts[1], [1.0 + 6.0 * 0.6, -2.0 + 6.0 * 0.8, 0.5 + 2.0]);
    approx3(pts[2], [1.0 + 3.0 * 0.6, -2.0 + 3.0 * 0.8, 0.5 + 4.0]);
    let done = resolve(s, &outcome(4, e.effect, 2, OUTCOME_APPLIED, "Ellipse1")).unwrap();
    assert_eq!(done.message, "Created Ellipse1 (a=3, b=2)");
    nc_session_destroy(s);

    // Degenerate corners (same u) end with refusal and no effect
    let s = ellipse_session(0);
    feed(s, &text(1, 0, "Corner")).unwrap();
    feed(s, &text(2, 0, "1,0,0")).unwrap();
    let deg = feed(s, &text(3, 0, "1,5,0")).unwrap();
    assert_eq!(
        (deg.transition, deg.message.as_str()),
        (4, "Ellipse: the two corners must differ in both directions")
    );
    nc_session_destroy(s);
}

#[test]
fn ellipse_diameter_vertical_and_from_foci_with_mark_foci() {
    // Diameter: (-4,0,0) to (4,0,0), second axis (0,2,0) -> center (0,0,0), a=4, b=2
    let s = ellipse_session(0);
    let r = feed(s, &text(1, 0, "Diameter")).unwrap();
    assert_eq!(
        (r.transition, r.message.as_str(), r.prompt),
        (1, "", "Start of first axis ( Vertical ):".to_string())
    );
    let r1 = feed(s, &text(2, 0, "-4,0,0")).unwrap();
    assert_eq!(r1.prompt, "End of first axis:".to_string());
    let r2 = feed(s, &text(3, 0, "4,0,0")).unwrap();
    assert_eq!(r2.prompt, "End of second axis:".to_string());
    let e = feed(s, &text(4, 0, "0,2,0")).unwrap();
    let pts = effect_points(s, 4, e.effect).unwrap();
    assert_eq!(pts.len(), 3);
    approx3(pts[0], [0.0, 0.0, 0.0]);
    approx3(pts[1], [4.0, 0.0, 0.0]);
    approx3(pts[2], [0.0, 2.0, 0.0]);
    let done = resolve(s, &outcome(4, e.effect, 1, OUTCOME_APPLIED, "Ellipse1")).unwrap();
    assert_eq!(done.message, "Created Ellipse1 (a=4, b=2)");
    nc_session_destroy(s);

    // Vertical: stands along CPlane z=(0,0,1)
    let s = ellipse_session(0);
    let r = feed(s, &text(1, 0, "Vertical")).unwrap();
    assert_eq!(
        r.message,
        "Ellipse: Vertical mode -- the ellipse stands on the construction plane"
    );
    feed(s, &point(2, 0, [0.0, 0.0, 0.0])).unwrap();
    feed(s, &point(3, 0, [3.0, 0.0, 0.0])).unwrap();
    let e = feed(s, &point(4, 0, [0.0, 0.0, 2.0])).unwrap();
    let pts = effect_points(s, 4, e.effect).unwrap();
    approx3(pts[0], [0.0, 0.0, 0.0]);
    approx3(pts[1], [3.0, 0.0, 0.0]);
    approx3(pts[2], [0.0, 0.0, 2.0]);
    let done = resolve(s, &outcome(4, e.effect, 1, OUTCOME_APPLIED, "Ellipse2")).unwrap();
    assert_eq!(done.message, "Created Ellipse2 (a=3, b=2)");
    nc_session_destroy(s);

    // Vertical refusal when first axis lies along CPlane normal
    let s = ellipse_session(0);
    feed(s, &text(1, 0, "Vertical")).unwrap();
    feed(s, &point(2, 0, [0.0, 0.0, 0.0])).unwrap();
    feed(s, &point(3, 0, [0.0, 0.0, 5.0])).unwrap();
    let bad = feed(s, &point(4, 0, [1.0, 0.0, 0.0])).unwrap();
    assert_eq!(
        (bad.transition, bad.message.as_str()),
        (
            4,
            "Ellipse: pick the first axis away from the centre along the construction plane"
        )
    );
    nc_session_destroy(s);

    // FromFoci + MarkFoci: foci (-1.5,0,0), (1.5,0,0), on (0,2,0) -> c=1.5, a=2.5, b=2
    let s = ellipse_session(0);
    let r = feed(s, &text(1, 0, "FromFoci")).unwrap();
    assert_eq!(
        (r.transition, r.prompt),
        (1, "First focus ( MarkFoci=No ):".to_string())
    );
    feed(s, &text(2, 0, "MarkFoci")).unwrap();
    let r1 = feed(s, &text(3, 0, "-1.5,0,0")).unwrap();
    assert!(r1.prompt.starts_with("Second focus "));
    let r2 = feed(s, &text(4, 0, "1.5,0,0")).unwrap();
    assert!(r2.prompt.starts_with("Point on ellipse "));
    let e = feed(s, &text(5, 0, "0,2,0")).unwrap();
    let pts = effect_points(s, 5, e.effect).unwrap();
    assert_eq!(
        pts.len(),
        5,
        "FromFoci + MarkFoci emits 3 ellipse points + 2 focus points"
    );
    approx3(pts[0], [0.0, 0.0, 0.0]);
    approx3(pts[1], [2.5, 0.0, 0.0]);
    approx3(pts[2], [0.0, 2.0, 0.0]);
    approx3(pts[3], [-1.5, 0.0, 0.0]);
    approx3(pts[4], [1.5, 0.0, 0.0]);
    let done = resolve(s, &outcome(5, e.effect, 1, OUTCOME_APPLIED, "Ellipse3")).unwrap();
    assert_eq!(done.message, "Created Ellipse3 (a=2.5, b=2)");
    nc_session_destroy(s);

    // Default centre flow + MarkFoci (BH-0007): centre (0,0,0), first axis (0,3,0)
    // (major, a=3), second (2,0,0) (b=2) -> c=sqrt(5) along the MAJOR (y) axis.
    let s = ellipse_session(0);
    feed(s, &text(1, 0, "MarkFoci")).unwrap();
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    feed(s, &text(3, 0, "0,3,0")).unwrap();
    let e = feed(s, &text(4, 0, "2,0,0")).unwrap();
    let pts = effect_points(s, 4, e.effect).unwrap();
    assert_eq!(pts.len(), 5, "MarkFoci places the foci in every flow");
    let c = 5.0_f64.sqrt();
    approx3(pts[3], [0.0, -c, 0.0]);
    approx3(pts[4], [0.0, c, 0.0]);
    nc_session_destroy(s);

    // FromFoci refusal when point lies on focal segment
    let s = ellipse_session(0);
    feed(s, &text(1, 0, "FromFoci")).unwrap();
    feed(s, &text(2, 0, "-2,0,0")).unwrap();
    feed(s, &text(3, 0, "2,0,0")).unwrap();
    let bad = feed(s, &text(4, 0, "0,0,0")).unwrap();
    assert_eq!(
        (bad.transition, bad.message.as_str()),
        (
            4,
            "Ellipse: the foci must differ and the point lie off the focal segment"
        )
    );
    nc_session_destroy(s);
}

#[test]
fn ellipse_around_curve_hands_off_before_first_point_and_refuses_after() {
    let s = ellipse_session(0);
    assert_eq!(feed(s, &text(1, 0, "AroundCurve")).err(), Some(UNSUPPORTED));
    assert_eq!(feed(s, &text(1, 0, "ar")).err(), Some(UNSUPPORTED));
    // Hand-off leaves session unchanged so request 1 still succeeds natively
    let r = feed(s, &text(1, 0, "0,0,0")).unwrap();
    assert_eq!(r.transition, 1);
    let after = feed(s, &text(2, 0, "AroundCurve")).unwrap();
    assert_eq!(
        (after.transition, after.message.as_str()),
        (1, "Ellipse: AroundCurve is chosen before the first point")
    );
    nc_session_destroy(s);
}

#[test]
fn ellipse_collected_points_checks_capacity_and_malformed_records() {
    let s = ellipse_session(0);
    feed(s, &point(1, 0, [1.0, 2.0, 3.0])).unwrap();
    feed(s, &point(2, 0, [4.0, 5.0, 6.0])).unwrap();

    // Capacity 1 -> CAPACITY with count == 2
    let mut small = [[0.0; 3]; 1];
    let mut rec = PointsRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<PointsRecord>() as u32,
        request: 0,
        effect: 0,
        count: 0,
        reserved: 0,
        points: small.as_mut_ptr(),
        points_capacity: 1,
    };
    assert_eq!(unsafe { nc_session_preview_points(s, &mut rec) }, CAPACITY);
    assert_eq!(rec.count, 2);

    // Nonzero request/effect or null record -> MALFORMED
    rec.request = 1;
    assert_eq!(unsafe { nc_session_preview_points(s, &mut rec) }, MALFORMED);
    assert_eq!(
        unsafe { nc_session_preview_points(s, ptr::null_mut()) },
        MALFORMED
    );

    nc_session_destroy(s);
    rec.request = 0;
    assert_eq!(unsafe { nc_session_preview_points(s, &mut rec) }, STALE);
}

// ---------------------------------------------------------------- Rectangle (#320)

fn rectangle(revision: u64) -> SessionHandle {
    let config = SessionConfig {
        version: ABI_VERSION,
        size: size_of::<SessionConfig>() as u32,
        command: 26, // CommandId::Rectangle
        reserved: 0,
        document_revision: revision,
        context: ptr::null(),
    };
    let mut b = Buffers::new(256);
    let mut r = b.record();
    let created = unsafe { nc_session_create(&config, &mut r) };
    assert_eq!(created.status, OK);
    assert_eq!(seen(&r, &b).transition, 1);
    created.session
}

fn rect_prompt(base: &str) -> String {
    format!("{base} ( 3Point  EdgeMidpoint  Vertical  Center  AroundCurve  Rounded ):")
}

fn rect_approx3(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
    (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol && (a[2] - b[2]).abs() <= tol
}

#[test]
fn rectangle_default_corners_and_non_world_cplane_and_elevation() {
    // Default corners on World Top with elevation (#151): first corner z=3 sets plane.
    let s = rectangle(10);
    let r1 = feed(s, &text(1, 10, "w0,0,3")).unwrap();
    assert_eq!(r1.transition, 1);
    assert_eq!(r1.prompt, rect_prompt("Other corner or length"));
    let r2 = feed(s, &text(2, 10, "w4,2,0")).unwrap();
    assert_eq!((r2.transition, r2.effect_kind), (2, 28));
    let pts = effect_points(s, 2, r2.effect).unwrap();
    assert_eq!(pts.len(), 4);
    assert!(rect_approx3(pts[0], [0.0, 0.0, 3.0], 1e-12));
    assert!(rect_approx3(pts[1], [4.0, 0.0, 3.0], 1e-12));
    assert!(rect_approx3(pts[2], [4.0, 2.0, 3.0], 1e-12));
    assert!(rect_approx3(pts[3], [0.0, 2.0, 3.0], 1e-12));
    let done = resolve(
        s,
        &outcome(2, r2.effect, 11, OUTCOME_APPLIED, "Rectangle 1"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Rectangle 1")
    );
    nc_session_destroy(s);

    // Non-world active CPlane (Front: x=(1,0,0), y=(0,0,1), z=(0,-1,0)):
    // typed local (1,2) and (5,7) must lie in world y=0, x in [1,5], z in [2,7].
    let unit = b"Millimeters";
    let front = ContextRecord {
        version: ABI_VERSION,
        size: size_of::<ContextRecord>() as u32,
        origin: [0.0, 0.0, 0.0],
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 0.0, 1.0],
        zaxis: [0.0, -1.0, 0.0],
        model_unit: unit.as_ptr(),
        model_unit_len: unit.len(),
        selection: ptr::null(),
        selection_len: 0,
    };
    let s = rectangle(0);
    let mut i1 = text(1, 0, "1,2");
    i1.context = &front;
    feed(s, &i1).unwrap();
    let mut i2 = text(2, 0, "5,7");
    i2.context = &front;
    let eff = feed(s, &i2).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 28));
    let pts = effect_points(s, 2, eff.effect).unwrap();
    assert_eq!(pts.len(), 4);
    assert!(rect_approx3(pts[0], [1.0, 0.0, 2.0], 1e-12));
    assert!(rect_approx3(pts[1], [5.0, 0.0, 2.0], 1e-12));
    assert!(rect_approx3(pts[2], [5.0, 0.0, 7.0], 1e-12));
    assert!(rect_approx3(pts[3], [1.0, 0.0, 7.0], 1e-12));
    nc_session_destroy(s);
}

#[test]
fn rectangle_typed_length_width_and_enter_square_and_numeric_precedence() {
    // At "Other corner or length:", typing "3" is length 3 (NOT 3Point!).
    // Pressing Enter at "Width. Press Enter to use length:" makes a 3x3 square.
    let s = rectangle(0);
    feed(s, &text(1, 0, "1,2,0")).unwrap();
    let r2 = feed(s, &text(2, 0, "3")).unwrap();
    assert_eq!(r2.transition, 1);
    assert_eq!(r2.prompt, rect_prompt("Width. Press Enter to use length"));
    let eff = feed(s, &input(3, 0, INPUT_ENTER)).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 28));
    let pts = effect_points(s, 3, eff.effect).unwrap();
    assert!(rect_approx3(pts[0], [1.0, 2.0, 0.0], 1e-12));
    assert!(rect_approx3(pts[2], [4.0, 5.0, 0.0], 1e-12));
    nc_session_destroy(s);

    // Zero length / zero width re-prompt without ending the command.
    let s = rectangle(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let bad_len = feed(s, &text(2, 0, "0")).unwrap();
    assert_eq!(bad_len.transition, 1);
    assert_eq!(bad_len.message, "Rectangle: the length must not be zero");
    assert_eq!(bad_len.prompt, rect_prompt("Other corner or length"));
    feed(s, &text(3, 0, "10")).unwrap();
    let bad_w = feed(s, &text(4, 0, "0")).unwrap();
    assert_eq!(bad_w.transition, 1);
    assert_eq!(bad_w.message, "Rectangle: the width must not be zero");
    assert_eq!(
        bad_w.prompt,
        rect_prompt("Width. Press Enter to use length")
    );
    let eff = feed(s, &text(5, 0, "6")).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 28));
    let pts = effect_points(s, 5, eff.effect).unwrap();
    assert!(rect_approx3(pts[2], [10.0, 6.0, 0.0], 1e-12));
    nc_session_destroy(s);
}

#[test]
fn rectangle_center_3point_vertical_and_rounded_variants() {
    // Center mode at elevation z=2 (#151): centre (5,3,2), corner (10,6,0) -> [0..10]x[0..6] at z=2.
    let s = rectangle(0);
    let r = feed(s, &text(1, 0, "Center")).unwrap();
    assert_eq!(r.prompt, rect_prompt("Center"));
    assert_eq!(
        r.message,
        "Rectangle: Center mode -- pick the centre, then a corner."
    );
    let r = feed(s, &text(2, 0, "w5,3,2")).unwrap();
    assert_eq!(r.prompt, rect_prompt("Corner"));
    let eff = feed(s, &text(3, 0, "w10,6,0")).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 28));
    let pts = effect_points(s, 3, eff.effect).unwrap();
    assert!(rect_approx3(pts[0], [0.0, 0.0, 2.0], 1e-12));
    assert!(rect_approx3(pts[2], [10.0, 6.0, 2.0], 1e-12));
    nc_session_destroy(s);

    // 3Point mode: rotated 3-4-5 edge from (0,0,0) to (3,4,0), side at (-4,3,0) -> width 5.
    let s = rectangle(0);
    let r = feed(s, &text(1, 0, "3P")).unwrap();
    assert_eq!(r.prompt, rect_prompt("Corner 1"));
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    feed(s, &text(3, 0, "3,4,0")).unwrap();
    let eff = feed(s, &text(4, 0, "-4,3,0")).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 28));
    let pts = effect_points(s, 4, eff.effect).unwrap();
    assert_eq!(pts.len(), 4);
    assert!(rect_approx3(pts[0], [0.0, 0.0, 0.0], 1e-12));
    assert!(rect_approx3(pts[1], [3.0, 4.0, 0.0], 1e-12));
    assert!(rect_approx3(pts[2], [-1.0, 7.0, 0.0], 1e-12));
    assert!(rect_approx3(pts[3], [-4.0, 3.0, 0.0], 1e-12));
    nc_session_destroy(s);

    // Vertical mode: edge (0,0,0)->(4,0,0), Enter uses width=4, pick below z=-1 -> z=-4.
    let s = rectangle(0);
    let r = feed(s, &text(1, 0, "Vertical")).unwrap();
    assert_eq!(r.prompt, rect_prompt("Start of edge"));
    assert_eq!(r.message, "");
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    feed(s, &text(3, 0, "4,0,0")).unwrap();
    let r = feed(s, &input(4, 0, INPUT_ENTER)).unwrap();
    assert_eq!(r.prompt, rect_prompt("Choose rectangle"));
    let eff = feed(s, &text(5, 0, "2,0,-1")).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 28));
    let pts = effect_points(s, 5, eff.effect).unwrap();
    assert!(rect_approx3(pts[0], [0.0, 0.0, 0.0], 1e-12));
    assert!(rect_approx3(pts[1], [4.0, 0.0, 0.0], 1e-12));
    assert!(rect_approx3(pts[2], [4.0, 0.0, -4.0], 1e-12));
    assert!(rect_approx3(pts[3], [0.0, 0.0, -4.0], 1e-12));
    nc_session_destroy(s);

    // Rounded + pass-through point on R2 arc at (2 - sqrt(2), 2 - sqrt(2), 0):
    // must solve back to radius = 2.0 and format "Created Rectangle 1 (corners R2)".
    let s = rectangle(5);
    feed(s, &text(1, 5, "Rounded")).unwrap();
    feed(s, &text(2, 5, "0,0,0")).unwrap();
    let r = feed(s, &text(3, 5, "10,6,0")).unwrap();
    assert_eq!(
        r.prompt,
        rect_prompt("Radius or point for rounded corner to pass through")
    );
    let pt = 2.0 - 2.0_f64.sqrt();
    let eff = feed(s, &point(4, 5, [pt, pt, 0.0])).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 28));
    let pts = effect_points(s, 4, eff.effect).unwrap();
    assert_eq!(pts.len(), 5);
    assert!((pts[4][0] - 2.0).abs() < 1e-12, "got r={}", pts[4][0]);
    let done = resolve(
        s,
        &outcome(4, eff.effect, 6, OUTCOME_APPLIED, "Rectangle 1"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Rectangle 1 (corners R2)")
    );
    nc_session_destroy(s);
}

#[test]
fn rectangle_refusals_invalid_retry_and_enter_escape_cancel() {
    // EdgeMidpoint (#556) and AroundCurve (#564) are implemented modes, chosen before the
    // first point; after it they refuse by name and keep the step.
    let s = rectangle(0);
    for (req, opt) in [(1, "EdgeMidpoint"), (2, "AroundCurve")] {
        let r = feed(s, &text(req, 0, opt)).unwrap();
        assert_eq!(r.transition, 1);
        assert!(r.message.starts_with(&format!("Rectangle: {opt} mode -- ")));
        assert!(!r.message.contains("not implemented"));
    }
    nc_session_destroy(s);
    let s = rectangle(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    for (req, opt) in [(2, "EdgeMidpoint"), (3, "AroundCurve")] {
        let r = feed(s, &text(req, 0, opt)).unwrap();
        assert_eq!(
            r.message,
            format!("Rectangle: {opt} is chosen before the first point")
        );
        assert_eq!(r.prompt, rect_prompt("Other corner or length"));
    }
    nc_session_destroy(s);
    let s = rectangle(0);
    // Invalid input retries at the same step.
    let typo = feed(s, &text(3, 0, "not_a_point")).unwrap();
    assert_eq!(typo.transition, 1);
    assert_eq!(typo.prompt, rect_prompt("First corner of rectangle"));
    // Vertical after first point refuses and stays at Other corner.
    feed(s, &text(4, 0, "0,0,0")).unwrap();
    let late_v = feed(s, &text(5, 0, "Vertical")).unwrap();
    assert_eq!(late_v.transition, 1);
    assert_eq!(
        late_v.message,
        "Rectangle: Vertical is chosen before the first point"
    );
    assert_eq!(late_v.prompt, rect_prompt("Other corner or length"));
    // Escape cancels with no effect.
    let esc = feed(s, &input(6, 0, INPUT_CANCEL)).unwrap();
    assert_eq!(
        (esc.transition, esc.effect, esc.message.as_str()),
        (4, 0, "Rectangle cancelled")
    );
    nc_session_destroy(s);

    // Zero-area default & Center & oversized Rounded radius refuse with no effect.
    let s = rectangle(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    let flat = feed(s, &text(2, 0, "10,0,0")).unwrap();
    assert_eq!(flat.transition, 4);
    assert!(flat.message.contains("no area"));
    nc_session_destroy(s);

    let s = rectangle(0);
    feed(s, &text(1, 0, "Rounded")).unwrap();
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    feed(s, &text(3, 0, "10,6,0")).unwrap();
    let big = feed(s, &text(4, 0, "4")).unwrap();
    assert_eq!(big.transition, 4);
    assert!(big.message.contains("larger than half the shorter side"));
    nc_session_destroy(s);

    // Enter at first corner cancels cleanly.
    let s = rectangle(0);
    let done = feed(s, &input(1, 0, INPUT_ENTER)).unwrap();
    assert_eq!(
        (done.transition, done.effect, done.message.as_str()),
        (4, 0, "Rectangle cancelled")
    );
    nc_session_destroy(s);
}

fn curve_point(request: u64, p: [f64; 3], tangent: &str) -> InputRecord {
    InputRecord {
        point: p,
        text: tangent.as_ptr(),
        text_len: tangent.len(),
        ..input(request, 0, INPUT_CURVE_POINT)
    }
}

fn rect_effect(s: SessionHandle, request: u64, r: &Seen) -> Vec<[f64; 3]> {
    assert_eq!((r.transition, r.effect_kind), (2, 28), "{}", r.message);
    effect_points(s, request, r.effect).unwrap()
}

#[test]
fn rectangle_edge_midpoint_world_rotated_rounded_and_refusals() {
    use narwhal_command_core::rectangle::{RectMode, RectStep, RECT_FLAG_PERMITS_ORTHO};
    // MEASURED spike/test_primitive_modes.py TestRectPlaneEdgeMidpoint: M=(0,0,0), E=(5,0,0).
    for (side, y) in [("2,3,0", 3.0), ("2,-3,0", -3.0)] {
        let s = rectangle(0);
        let m = feed(s, &text(1, 0, "EdgeMidpoint")).unwrap();
        assert_eq!(
            m.message,
            "Rectangle: EdgeMidpoint mode -- pick the midpoint of the first edge, an end of that edge, then a point on the opposite side."
        );
        assert_eq!(m.prompt, rect_prompt("Midpoint of first edge"));
        let st = rect_state(s).unwrap();
        assert_eq!(st.mode, RectMode::EdgeMidpoint as u32);
        assert_eq!(st.step_count, 3);
        assert_eq!(
            st.steps[..3],
            [
                RectStep::EdgeMid as u32,
                RectStep::EdgeEnd as u32,
                RectStep::EdgeOpposite as u32
            ]
        );
        assert_eq!(
            feed(s, &text(2, 0, "0,0,0")).unwrap().prompt,
            rect_prompt("End of first edge")
        );
        let st = rect_state(s).unwrap();
        assert_eq!(st.step_index, 1);
        assert_ne!(
            st.flags & RECT_FLAG_PERMITS_ORTHO,
            0,
            "the edge end keeps Ortho"
        );
        assert_eq!(
            feed(s, &text(3, 0, "5,0,0")).unwrap().prompt,
            rect_prompt("Opposite side")
        );
        let r = feed(s, &text(4, 0, side)).unwrap();
        let pts = rect_effect(s, 4, &r);
        assert_eq!(
            pts,
            vec![
                [-5.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [5.0, y, 0.0],
                [-5.0, y, 0.0]
            ]
        );
        nc_session_destroy(s);
    }

    // 30-degree rotated CPlane: corners are the CPlane-local rectangle mapped to world.
    let (sn, cs) = std::f64::consts::FRAC_PI_6.dsin_cos();
    let rot = ContextRecord {
        origin: [0.0; 3],
        xaxis: [cs, sn, 0.0],
        yaxis: [-sn, cs, 0.0],
        zaxis: [0.0, 0.0, 1.0],
        ..front("Millimeters", &[])
    };
    let s = rectangle(0);
    for (req, t) in [(1, "EdgeMidpoint"), (2, "0,0,0"), (3, "5,0,0")] {
        feed(s, &with_context(text(req, 0, t), &rot)).unwrap();
    }
    let r = feed(s, &with_context(text(4, 0, "2,3,0"), &rot)).unwrap();
    let pts = rect_effect(s, 4, &r);
    let world = |u: f64, v: f64| [u * cs - v * sn, u * sn + v * cs, 0.0];
    for (got, want) in pts.iter().zip([
        world(-5.0, 0.0),
        world(5.0, 0.0),
        world(5.0, 3.0),
        world(-5.0, 3.0),
    ]) {
        assert!(rect_approx3(*got, want, 1e-12), "{got:?} vs {want:?}");
    }
    nc_session_destroy(s);

    // EdgeMidpoint + Rounded: the radius follows the three picks.
    let s = rectangle(0);
    for (req, t) in [
        (1, "EdgeMidpoint"),
        (2, "Rounded"),
        (3, "0,0,0"),
        (4, "5,0,0"),
        (5, "2,3,0"),
    ] {
        assert_eq!(feed(s, &text(req, 0, t)).unwrap().transition, 1, "{t}");
    }
    let r = feed(s, &text(6, 0, "0.5")).unwrap();
    let pts = rect_effect(s, 6, &r);
    assert_eq!(pts.len(), 5);
    assert_eq!(pts[4][0], 0.5);
    let done = resolve(s, &outcome(6, r.effect, 1, OUTCOME_APPLIED, "Rectangle 1")).unwrap();
    assert_eq!(done.message, "Created Rectangle 1 (corners R0.5)");
    nc_session_destroy(s);

    // Vertical then EdgeMidpoint: the later shape replaces the earlier one.
    let s = rectangle(0);
    for (req, t) in [
        (1, "Vertical"),
        (2, "EdgeMidpoint"),
        (3, "0,0,0"),
        (4, "5,0,0"),
    ] {
        feed(s, &text(req, 0, t)).unwrap();
    }
    let r = feed(s, &text(5, 0, "2,3,0")).unwrap();
    assert_eq!(rect_effect(s, 5, &r)[2], [5.0, 3.0, 0.0]);
    nc_session_destroy(s);

    // Refusals by name, no effect: zero-length edge, side point on the edge line.
    for (picks, why) in [
        (
            ["1,2,0", "1,2,0", "1,5,0"],
            "Rectangle: EdgeMidpoint: the midpoint and edge end must differ",
        ),
        (
            ["0,0,0", "5,0,0", "8,0,0"],
            "Rectangle: EdgeMidpoint: the side point lies on the edge line",
        ),
    ] {
        let s = rectangle(0);
        feed(s, &text(1, 0, "EdgeMidpoint")).unwrap();
        feed(s, &text(2, 0, picks[0])).unwrap();
        feed(s, &text(3, 0, picks[1])).unwrap();
        let r = feed(s, &text(4, 0, picks[2])).unwrap();
        assert_eq!((r.transition, r.effect, r.message.as_str()), (4, 0, why));
        nc_session_destroy(s);
    }
}

#[test]
fn rectangle_around_curve_perpendicular_frame_rounded_and_refusals() {
    use narwhal_command_core::rectangle::{
        RectMode, RectStep, RECT_FLAG_PERMITS_ORTHO, RECT_FLAG_STEP_OBJECTS,
    };
    let s = rectangle(0);
    let m = feed(s, &text(1, 0, "AroundCurve")).unwrap();
    assert_eq!(
        m.message,
        "Rectangle: AroundCurve mode -- select a curve, pick the center on the curve, then a corner."
    );
    assert_eq!(m.prompt, rect_prompt("Select curve"));
    let st = rect_state(s).unwrap();
    assert_eq!(st.mode, RectMode::AroundCurve as u32);
    assert_ne!(st.flags & RECT_FLAG_STEP_OBJECTS, 0);
    assert_eq!(
        st.steps[..st.step_count as usize],
        [
            RectStep::CurveSelect as u32,
            RectStep::CurveCenter as u32,
            RectStep::CurveCorner as u32
        ]
    );
    // A viewport point is not a curve; a curve point before the centre step is refused.
    assert!(feed(s, &point(2, 0, [1.0, 2.0, 3.0]))
        .unwrap()
        .message
        .contains("requires a curve"));
    let early = feed(s, &curve_point(3, [0.0; 3], "0,0,1")).unwrap();
    assert!(early
        .message
        .contains("only accepted at the AroundCurve centre"));
    let sel = feed(s, &text(4, 0, "ZLine 1")).unwrap();
    assert_eq!(sel.prompt, rect_prompt("Center of rectangle"));
    // An unsnapped centre is refused: the host must put it on the curve.
    let raw = feed(s, &text(5, 0, "0,0,4")).unwrap();
    assert_eq!(
        (raw.transition, raw.prompt.clone()),
        (1, rect_prompt("Center of rectangle"))
    );
    assert!(raw.message.contains("snapped onto the selected curve"));
    let c = feed(s, &curve_point(6, [0.0, 0.0, 4.0], "0.0,0.0,10.0")).unwrap();
    assert_eq!(c.prompt, rect_prompt("Corner"));
    let st = rect_state(s).unwrap();
    assert_eq!(
        st.flags & RECT_FLAG_PERMITS_ORTHO,
        0,
        "the corner does not take Ortho"
    );
    // Line along +Z, CPlane normal +Z: the frame falls back to x=(1,0,0), y=(0,1,0) at z=4;
    // the off-plane corner (3,2,9) is projected into z=4.
    let r = feed(s, &text(7, 0, "3,2,9")).unwrap();
    assert_eq!(
        rect_effect(s, 7, &r),
        vec![
            [-3.0, -2.0, 4.0],
            [3.0, -2.0, 4.0],
            [3.0, 2.0, 4.0],
            [-3.0, 2.0, 4.0]
        ]
    );
    let done = resolve(s, &outcome(7, r.effect, 1, OUTCOME_APPLIED, "Rectangle 1")).unwrap();
    assert_eq!(done.message, "Created Rectangle 1");
    nc_session_destroy(s);

    // A tilted tangent: every corner lies in the plane perpendicular to it, centred on the
    // curve point.
    let p = [7.0, 7.0, 1.0];
    let t: [f64; 3] = [-1.0, 1.0, 0.5];
    let s = rectangle(0);
    feed(s, &text(1, 0, "AroundCurve")).unwrap();
    feed(s, &text(2, 0, "Arc 1")).unwrap();
    feed(s, &curve_point(3, p, "-1,1,0.5")).unwrap();
    let r = feed(s, &text(4, 0, "9,9,4")).unwrap();
    let pts = rect_effect(s, 4, &r);
    let tl = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
    let mut centre = [0.0; 3];
    for q in &pts {
        let d = (q[0] - p[0]) * t[0] + (q[1] - p[1]) * t[1] + (q[2] - p[2]) * t[2];
        assert!(
            (d / tl).abs() < 1e-12,
            "corner {q:?} off the perpendicular plane"
        );
        for k in 0..3 {
            centre[k] += q[k] / 4.0;
        }
    }
    assert!(rect_approx3(centre, p, 1e-12));
    nc_session_destroy(s);

    // Rounded + AroundCurve; zero-area corner; degenerate tangent; malformed curve points.
    let s = rectangle(0);
    for (req, t) in [(1, "AroundCurve"), (2, "Rounded"), (3, "ZLine 1")] {
        feed(s, &text(req, 0, t)).unwrap();
    }
    feed(s, &curve_point(4, [0.0, 0.0, 4.0], "0,0,1")).unwrap();
    feed(s, &text(5, 0, "3,2,4")).unwrap();
    let r = feed(s, &text(6, 0, "0.5")).unwrap();
    assert_eq!(rect_effect(s, 6, &r).len(), 5);
    nc_session_destroy(s);

    let s = rectangle(0);
    feed(s, &text(1, 0, "AroundCurve")).unwrap();
    feed(s, &text(2, 0, "ZLine 1")).unwrap();
    assert_eq!(
        feed(s, &curve_point(3, [0.0; 3], "0,0")).err(),
        Some(MALFORMED)
    );
    assert_eq!(
        feed(s, &curve_point(3, [0.0; 3], "0,0,nan")).err(),
        Some(MALFORMED)
    );
    feed(s, &curve_point(3, [0.0, 0.0, 4.0], "0,0,1")).unwrap();
    let flat = feed(s, &text(4, 0, "3,0,4")).unwrap();
    assert_eq!((flat.transition, flat.effect), (4, 0));
    assert_eq!(
        flat.message,
        "Rectangle: the centre and the corner must differ in both directions -- that rectangle would have no area"
    );
    nc_session_destroy(s);

    let s = rectangle(0);
    feed(s, &text(1, 0, "AroundCurve")).unwrap();
    feed(s, &text(2, 0, "ZLine 1")).unwrap();
    let degenerate = feed(s, &curve_point(3, [0.0; 3], "0,0,0")).unwrap();
    assert_eq!(
        (degenerate.transition, degenerate.message.as_str()),
        (
            4,
            "Rectangle: the curve has a degenerate tangent at that point"
        )
    );
    nc_session_destroy(s);

    // Only Rectangle accepts a curve point.
    let (pt_s, _) = create(0);
    assert_eq!(
        feed(pt_s, &curve_point(1, [0.0; 3], "0,0,1")).err(),
        Some(MALFORMED)
    );
    nc_session_destroy(pt_s);
}

fn rect_state(s: SessionHandle) -> Result<RectangleStateRecord, i32> {
    let mut rec = RectangleStateRecord {
        version: ABI_VERSION,
        size: size_of::<RectangleStateRecord>() as u32,
        mode: 0,
        step: 0,
        flags: 0,
        point_count: 0,
        scalar: 0.0,
        points: [[0.0; 3]; 4],
        step_index: u32::MAX,
        step_count: u32::MAX,
        steps: [u32::MAX; 8],
    };
    match unsafe { nc_session_rectangle_state(s, &mut rec) } {
        OK => Ok(rec),
        status => Err(status),
    }
}

#[test]
fn rectangle_state_query_zero_radius_elevated_3point_and_vertical_projection() {
    use narwhal_command_core::rectangle::{
        RectMode, RectStep, RECT_FLAG_HAS_TYPED_LENGTH, RECT_FLAG_HAS_VERT_HEIGHT,
        RECT_FLAG_PERMITS_ORTHO, RECT_FLAG_ROUNDED, RECT_FLAG_STEP_DISTANCE,
    };

    // 1. State query tracks accepted points, mode, step, flags, and scalar without re-parsing.
    let s = rectangle(0);
    let st = rect_state(s).unwrap();
    assert_eq!(
        (st.mode, st.step, st.point_count),
        (RectMode::Default as u32, RectStep::FirstCorner as u32, 0)
    );
    assert_ne!(st.flags & RECT_FLAG_PERMITS_ORTHO, 0);
    assert_eq!(st.flags & RECT_FLAG_STEP_DISTANCE, 0);

    feed(s, &text(1, 0, "1,2,3")).unwrap();
    let st = rect_state(s).unwrap();
    assert_eq!(st.step, RectStep::OtherOrLength as u32);
    assert_eq!(st.point_count, 1);
    assert!(rect_approx3(st.points[0], [1.0, 2.0, 3.0], 1e-12));
    assert_eq!(st.flags & RECT_FLAG_PERMITS_ORTHO, 0);
    assert_ne!(st.flags & RECT_FLAG_STEP_DISTANCE, 0);

    feed(s, &text(2, 0, "10")).unwrap();
    let st = rect_state(s).unwrap();
    assert_eq!(st.step, RectStep::Width as u32);
    assert_ne!(st.flags & RECT_FLAG_HAS_TYPED_LENGTH, 0);
    assert!((st.scalar - 10.0).abs() < 1e-12);

    feed(s, &text(3, 0, "Rounded")).unwrap();
    let st = rect_state(s).unwrap();
    assert_ne!(st.flags & RECT_FLAG_ROUNDED, 0);

    // Non-Rectangle session returns UNSUPPORTED; closed session returns CLOSED; null -> MALFORMED.
    let (pt_s, _) = create(0);
    assert_eq!(rect_state(pt_s).err(), Some(UNSUPPORTED));
    nc_session_destroy(pt_s);
    assert_eq!(
        unsafe { nc_session_rectangle_state(s, ptr::null_mut()) },
        MALFORMED
    );
    feed(s, &input(4, 0, INPUT_CANCEL)).unwrap();
    assert_eq!(rect_state(s).err(), Some(CLOSED));
    nc_session_destroy(s);

    // 2. Rounded with radius == 0 emits a plain 4-point sharp rectangle (no degenerate arcs).
    let s = rectangle(10);
    feed(s, &text(1, 10, "Rounded")).unwrap();
    feed(s, &text(2, 10, "0,0,0")).unwrap();
    feed(s, &text(3, 10, "10,6,0")).unwrap();
    let eff = feed(s, &text(4, 10, "0")).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 28));
    let pts = effect_points(s, 4, eff.effect).unwrap();
    assert_eq!(pts.len(), 4, "r=0 emits plain 4-corner rectangle");
    let done = resolve(
        s,
        &outcome(4, eff.effect, 11, OUTCOME_APPLIED, "Rectangle 1"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Rectangle 1")
    );
    nc_session_destroy(s);

    // 3. Elevated 3Point matches bridge.py::make_rectangle_3point (projects onto active CPlane w=0).
    let s = rectangle(0);
    feed(s, &text(1, 0, "3Point")).unwrap();
    feed(s, &text(2, 0, "w0,0,5")).unwrap();
    feed(s, &text(3, 0, "w3,4,5")).unwrap();
    let eff = feed(s, &text(4, 0, "w-4,3,5")).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 28));
    let pts = effect_points(s, 4, eff.effect).unwrap();
    assert_eq!(pts.len(), 4);
    assert!(rect_approx3(pts[0], [0.0, 0.0, 0.0], 1e-12));
    assert!(rect_approx3(pts[1], [3.0, 4.0, 0.0], 1e-12));
    assert!(rect_approx3(pts[2], [-1.0, 7.0, 0.0], 1e-12));
    assert!(rect_approx3(pts[3], [-4.0, 3.0, 0.0], 1e-12));
    nc_session_destroy(s);

    // 4. Vertical with elevated edge end b=(4,0,3) projects b into active CPlane through a=(0,0,0)
    // so the edge stays horizontal and the vertical height equals the typed height (5.0).
    let s = rectangle(0);
    feed(s, &text(1, 0, "Vertical")).unwrap();
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    feed(s, &text(3, 0, "w4,0,3")).unwrap();
    feed(s, &text(4, 0, "5")).unwrap();
    let st = rect_state(s).unwrap();
    assert_eq!(st.mode, RectMode::Vertical as u32);
    assert_ne!(st.flags & RECT_FLAG_HAS_VERT_HEIGHT, 0);
    assert!((st.scalar - 5.0).abs() < 1e-12);
    let eff = feed(s, &text(5, 0, "w2,0,1")).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 28));
    let pts = effect_points(s, 5, eff.effect).unwrap();
    assert_eq!(pts.len(), 4);
    assert!(rect_approx3(pts[0], [0.0, 0.0, 0.0], 1e-12));
    assert!(rect_approx3(pts[1], [4.0, 0.0, 0.0], 1e-12));
    assert!(rect_approx3(pts[2], [4.0, 0.0, 5.0], 1e-12));
    assert!(rect_approx3(pts[3], [0.0, 0.0, 5.0], 1e-12));
    nc_session_destroy(s);
}

// ---------------------------------------------------------------- Plane (#713)
// MEASURED `PlaneCmd` (commands.py at c2fa54f1, the Python twin this session replaces): the
// Rectangle corner machine with the Plane name, prompts and option list, emitting one
// CREATE_PLANAR_SURFACE (29) effect whose four corners the host caps into ONE planar face.

fn plane(revision: u64) -> SessionHandle {
    let mut b = Buffers::new(256);
    let mut r = b.record();
    let created = unsafe { nc_session_create(&config(27, revision), &mut r) };
    assert_eq!(created.status, OK);
    let first = seen(&r, &b);
    assert_eq!(first.transition, 1);
    assert_eq!(first.prompt, plane_prompt("First corner of plane"));
    created.session
}

fn plane_prompt(base: &str) -> String {
    format!("{base} ( 3Point  EdgeMidpoint  Vertical  Center  AroundCurve ):")
}

fn plane_effect(s: SessionHandle, request: u64, r: &Seen) -> Vec<[f64; 3]> {
    assert_eq!((r.transition, r.effect_kind), (2, 29), "{}", r.message);
    effect_points(s, request, r.effect).unwrap()
}

#[test]
fn plane_default_corners_typed_length_and_exact_area_message() {
    let s = plane(10);
    let r1 = feed(s, &text(1, 10, "5,3,2")).unwrap();
    assert_eq!(r1.prompt, plane_prompt("Other corner or length"));
    let r2 = feed(s, &text(2, 10, "0,0,7")).unwrap();
    let pts = plane_effect(s, 2, &r2);
    // Python's `make_rectangle` order, at the first corner's elevation.
    assert_eq!(
        pts,
        vec![
            [0.0, 0.0, 2.0],
            [5.0, 0.0, 2.0],
            [5.0, 3.0, 2.0],
            [0.0, 3.0, 2.0]
        ]
    );
    let done = resolve(s, &outcome(2, r2.effect, 11, OUTCOME_APPLIED, "Plane 1")).unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (3, "Created Plane 1 (planar surface, area 15)")
    );
    nc_session_destroy(s);

    // A typed length asks for the width; Enter there makes the square.
    let s = plane(0);
    feed(s, &text(1, 0, "1,2,0")).unwrap();
    let w = feed(s, &text(2, 0, "2.5")).unwrap();
    assert_eq!(w.prompt, plane_prompt("Width. Press Enter to use length"));
    let eff = feed(s, &input(3, 0, INPUT_ENTER)).unwrap();
    let pts = plane_effect(s, 3, &eff);
    assert!(rect_approx3(pts[2], [3.5, 4.5, 0.0], 1e-12));
    let done = resolve(s, &outcome(3, eff.effect, 1, OUTCOME_APPLIED, "Plane 2")).unwrap();
    assert_eq!(done.message, "Created Plane 2 (planar surface, area 6.25)");
    nc_session_destroy(s);

    // Refusals carry the Plane name.
    let s = plane(0);
    feed(s, &text(1, 0, "0,0,0")).unwrap();
    assert_eq!(
        feed(s, &text(2, 0, "0")).unwrap().message,
        "Plane: the length must not be zero"
    );
    let flat = feed(s, &text(3, 0, "5,0,0")).unwrap();
    assert_eq!(
        (flat.transition, flat.message.as_str()),
        (
            4,
            "Plane: the two corners must differ in both directions -- that rectangle would have no area"
        )
    );
    nc_session_destroy(s);
    let s = plane(0);
    let c = feed(s, &input(1, 0, INPUT_ENTER)).unwrap();
    assert_eq!((c.transition, c.message.as_str()), (4, "Plane cancelled"));
    nc_session_destroy(s);
}

#[test]
fn plane_modes_follow_plane_cmd_not_rectangle() {
    use narwhal_command_core::rectangle::{RectMode, RECT_FLAG_PERMITS_ORTHO};
    // 3Point and EdgeMidpoint switch silently; Center is refused by name; Rounded is no
    // Plane option, so it is read as a (bad) point.
    let s = plane(0);
    let m = feed(s, &text(1, 0, "Center")).unwrap();
    assert_eq!(
        (m.transition, m.message.as_str()),
        (1, "Plane: the Center option is not implemented yet")
    );
    assert_eq!(rect_state(s).unwrap().mode, RectMode::Default as u32);
    let m = feed(s, &text(2, 0, "3Point")).unwrap();
    assert_eq!((m.transition, m.message.as_str()), (1, ""));
    assert_eq!(m.prompt, plane_prompt("Corner 1"));
    feed(s, &text(3, 0, "0,0,0")).unwrap();
    feed(s, &text(4, 0, "4,0,0")).unwrap();
    let eff = feed(s, &text(5, 0, "1,2,0")).unwrap();
    let pts = plane_effect(s, 5, &eff);
    assert!(rect_approx3(pts[2], [4.0, 2.0, 0.0], 1e-12));
    nc_session_destroy(s);

    let s = plane(0);
    let r = feed(s, &text(1, 0, "Rounded")).unwrap();
    assert_eq!(r.transition, 1);
    assert!(!r.message.contains("Rounded --"), "{}", r.message);
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    let late = feed(s, &text(3, 0, "3Point")).unwrap();
    assert_eq!(
        late.message,
        "Plane: 3Point is chosen before the first point"
    );
    assert_eq!(rect_state(s).unwrap().mode, RectMode::Default as u32);
    let st = rect_state(s).unwrap();
    assert_eq!(
        st.flags & RECT_FLAG_PERMITS_ORTHO,
        0,
        "Other corner refuses Ortho"
    );
    nc_session_destroy(s);

    let s = plane(0);
    let m = feed(s, &text(1, 0, "EdgeMidpoint")).unwrap();
    assert_eq!(
        (m.message.as_str(), m.prompt.clone()),
        ("", plane_prompt("Midpoint of first edge"))
    );
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    feed(s, &text(3, 0, "0,0,0")).unwrap();
    let bad = feed(s, &text(4, 0, "2,3,0")).unwrap();
    assert_eq!(
        (bad.transition, bad.message.as_str()),
        (
            4,
            "Plane: EdgeMidpoint: the midpoint and edge end must differ"
        )
    );
    nc_session_destroy(s);

    // The 3Point builder's refusal is prefixed with the command name (Rectangle's is not).
    let s = plane(0);
    feed(s, &text(1, 0, "3Point")).unwrap();
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    feed(s, &text(3, 0, "0,0,0")).unwrap();
    let bad = feed(s, &text(4, 0, "1,2,0")).unwrap();
    assert_eq!(
        bad.message,
        "Plane: 3Point rectangle: the two adjacent corners must differ (they are 0 apart)"
    );
    nc_session_destroy(s);

    // AroundCurve: Plane's centre prompt, and its corner keeps Ortho (Python's mixin).
    let s = plane(0);
    let m = feed(s, &text(1, 0, "AroundCurve")).unwrap();
    assert_eq!(
        m.message,
        "Plane: AroundCurve mode -- select a curve, pick the center on the curve, then a corner."
    );
    let sel = feed(s, &text(2, 0, "ZLine 1")).unwrap();
    assert_eq!(sel.prompt, plane_prompt("Center of plane"));
    let c = feed(s, &curve_point(3, [0.0, 0.0, 4.0], "0,0,10")).unwrap();
    assert_eq!(c.prompt, plane_prompt("Corner"));
    assert_ne!(rect_state(s).unwrap().flags & RECT_FLAG_PERMITS_ORTHO, 0);
    let eff = feed(s, &text(4, 0, "2,3,4")).unwrap();
    let pts = plane_effect(s, 4, &eff);
    assert!(pts.iter().all(|p| (p[2] - 4.0).abs() < 1e-12));
    let done = resolve(s, &outcome(4, eff.effect, 1, OUTCOME_APPLIED, "Plane 3")).unwrap();
    assert_eq!(done.message, "Created Plane 3 (planar surface, area 24)");
    nc_session_destroy(s);

    // Vertical: Enter at the height uses the edge length; the side pick chooses below.
    let s = plane(0);
    assert_eq!(feed(s, &text(1, 0, "Vertical")).unwrap().message, "");
    feed(s, &text(2, 0, "0,0,0")).unwrap();
    feed(s, &text(3, 0, "4,0,0")).unwrap();
    feed(s, &input(4, 0, INPUT_ENTER)).unwrap();
    let eff = feed(s, &text(5, 0, "1,0,-2")).unwrap();
    let pts = plane_effect(s, 5, &eff);
    assert!(pts
        .iter()
        .any(|p| rect_approx3(*p, [4.0, 0.0, -4.0], 1e-12)));
    nc_session_destroy(s);
}

#[test]
fn fillet_edge_lifecycle_emits_typed_effect_and_acknowledges_applied() {
    let box_sel = ["Box"];
    let box_refs = refs(&box_sel);
    let box_ctx = top(&box_refs);
    let other_sel = ["OtherBox"];
    let other_refs = refs(&other_sel);
    let other_ctx = top(&other_refs);

    let (s, first) = create_command(24, 10, ptr::null());
    assert_eq!(first.transition, 1);
    assert_eq!(
        first.prompt,
        "Select edges to fillet. Press Enter when done ( ShowRadius=Yes  NextRadius=1  FromTwoPoints  ChainEdges  FaceEdges  PreviousEdgeSelection  Preview=No  Edit ):"
    );

    // Enter with no edges selected stays in SELECT_EDGES.
    let empty = feed(s, &input(1, 10, INPUT_ENTER)).unwrap();
    assert_eq!(
        (empty.transition, empty.message.as_str()),
        (1, "FilletEdge: no edges selected")
    );

    // NextRadius inline, pending sub-prompt, and non-positive refusal.
    let set_r = feed(s, &text(2, 10, "NextRadius=0.5")).unwrap();
    assert_eq!(set_r.message, "FilletEdge: next edge radius 0.5");
    let ask_r = feed(s, &text(3, 10, "NextRadius")).unwrap();
    assert_eq!(ask_r.prompt, "Fillet radius <0.5>:");
    let keep_r = feed(s, &input(4, 10, INPUT_ENTER)).unwrap();
    assert!(
        keep_r.prompt.contains("NextRadius=0.5"),
        "{}",
        keep_r.prompt
    );
    let bad_r = feed(s, &text(5, 10, "NextRadius=-2")).unwrap();
    assert_eq!(
        bad_r.message,
        "FilletEdge: the radius must be positive and finite (got -2)"
    );
    assert!(bad_r.prompt.contains("NextRadius=1"), "reset to default");
    feed(s, &text(6, 10, "NextRadius=0.5")).unwrap();

    // Pick edges 1 and 3 on Box, reject a pick on OtherBox, remove & re-add edge 3.
    let p1 = feed(s, &with_context(point(7, 10, [1.0, 1.0, 0.0]), &box_ctx)).unwrap();
    assert_eq!(p1.message, "1 edge(s) selected -- press Enter when done");
    let cross = feed(s, &with_context(point(8, 10, [2.0, 1.0, 0.0]), &other_ctx)).unwrap();
    assert_eq!(
        cross.message,
        "FilletEdge: edge 2 belongs to OtherBox, but the first edge belongs to Box"
    );
    let p3 = feed(s, &with_context(point(9, 10, [3.0, 1.0, 0.0]), &box_ctx)).unwrap();
    assert_eq!(p3.message, "2 edge(s) selected -- press Enter when done");
    let rm3 = feed(s, &with_context(point(10, 10, [3.0, -1.0, 0.0]), &box_ctx)).unwrap();
    assert_eq!(rm3.message, "1 edge(s) selected -- press Enter when done");
    let rm_missing = feed(s, &with_context(point(11, 10, [3.0, -1.0, 0.0]), &box_ctx)).unwrap();
    assert_eq!(rm_missing.message, "that edge is not selected");
    feed(s, &with_context(point(12, 10, [3.0, 1.0, 0.0]), &box_ctx)).unwrap();

    // First Enter enters EDIT_HANDLES.
    let edit_handles = feed(s, &input(13, 10, INPUT_ENTER)).unwrap();
    assert_eq!(edit_handles.transition, 1);
    assert_eq!(
        edit_handles.message,
        "Edit radius handles, then press Enter to accept"
    );
    assert_eq!(
        edit_handles.prompt,
        "Select fillet handle to edit. Press Enter when done ( ShowRadius=Yes  AddHandle  CopyHandle  SetAll  LinkHandles=No  RailType=RollingBall  SelectEdges  TrimAndJoin=Yes  Preview=No ):"
    );

    // Endpoint 1 radius edit on edge 1 -> variable (0.5, 1.25); non-positive refused.
    let bad_h = feed(s, &with_context(point(14, 10, [1.0, 4.0, 0.0]), &box_ctx)).unwrap();
    assert_eq!(
        bad_h.message,
        "FilletEdge: the radius must be finite and positive"
    );
    let ok_h = feed(s, &with_context(point(15, 10, [1.0, 4.0, 1.25]), &box_ctx)).unwrap();
    assert_eq!(ok_h.message, "FilletEdge: radius 1.25");

    // Re-picking a selected edge never resets its edited law.
    let edited = [[1.0, 0.5, 1.25], [3.0, 0.5, 0.5]];
    assert_eq!(bevel_state(s).unwrap().edges, edited);
    // SelectEdges returns to SELECT_EDGES; scalar edit + pair restore (ops 5/6) keeps (0.5, 1.25).
    let back = feed(s, &text(16, 10, "SelectEdges")).unwrap();
    assert_eq!(back.message, "Select more edges. Press Enter when done.");
    assert!(back.prompt.starts_with("Select edges to fillet."));
    feed(s, &text(17, 10, "NextRadius=2")).unwrap();
    feed(s, &with_context(point(18, 10, [1.0, 1.0, 0.0]), &box_ctx)).unwrap();
    assert_eq!(bevel_state(s).unwrap().edges, edited);
    feed(s, &text(19, 10, "NextRadius=0.5")).unwrap();
    feed(s, &with_context(point(20, 10, [1.0, 2.0, 0.9]), &box_ctx)).unwrap();
    feed(s, &with_context(point(21, 10, [1.0, 5.0, 0.5]), &box_ctx)).unwrap();
    feed(s, &with_context(point(22, 10, [1.0, 6.0, 1.25]), &box_ctx)).unwrap();
    feed(s, &input(23, 10, INPUT_ENTER)).unwrap();

    // Second Enter emits NC_EFFECT_FILLET_EDGES (26).
    let eff = feed(s, &input(24, 10, INPUT_ENTER)).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 26));
    assert_eq!(eff.effect_revision, 10);
    assert_eq!(eff.point, [0.5, 7.0, 2.0]);
    assert_eq!(effect_names(s, 24, eff.effect).unwrap(), ["Box"]);
    assert_eq!(
        effect_points(s, 24, eff.effect).unwrap(),
        [[0.5, 7.0, 2.0], [1.0, 0.5, 1.25], [3.0, 0.5, 0.5]]
    );

    let claimed = claim(s, 24, eff.effect, 10).unwrap();
    assert_eq!((claimed.effect_kind, claimed.point), (26, [0.5, 7.0, 2.0]));
    assert_eq!(claim(s, 24, eff.effect, 10).err(), Some(DUPLICATE));

    // APPLIED must advance revision and provide a non-empty display name.
    assert_eq!(
        resolve(
            s,
            &outcome(24, eff.effect, 10, OUTCOME_APPLIED, "Filleted_1")
        )
        .unwrap_err(),
        MALFORMED
    );
    assert_eq!(
        resolve(s, &outcome(24, eff.effect, 11, OUTCOME_APPLIED, "")).unwrap_err(),
        MALFORMED
    );
    let done = resolve(
        s,
        &outcome(24, eff.effect, 11, OUTCOME_APPLIED, "Filleted_1"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (
            3,
            "Filleted 2 edge(s) of Box at radius 0.5..1.25: Filleted_1"
        )
    );
    nc_session_destroy(s);
}

/// The handle-edit options: SetAll sets every selected edge's handles to one radius;
/// the variable-radius options are refused by name and change nothing.
#[test]
fn fillet_edge_set_all_and_refused_handle_options() {
    let box_sel = ["Box"];
    let box_refs = refs(&box_sel);
    let box_ctx = top(&box_refs);
    let (s, _) = create_command(24, 10, ptr::null());
    feed(s, &with_context(point(1, 10, [1.0, 1.0, 0.0]), &box_ctx)).unwrap();
    // SetAll before the handle phase changes nothing.
    let early = feed(s, &text(2, 10, "SetAll=3")).unwrap();
    assert_eq!(early.message, "FilletEdge: select edges before SetAll");
    feed(s, &with_context(point(3, 10, [3.0, 1.0, 0.0]), &box_ctx)).unwrap();
    assert_eq!(
        bevel_state(s).unwrap().edges,
        [[1.0, 1.0, 1.0], [3.0, 1.0, 1.0]]
    );
    feed(s, &input(4, 10, INPUT_ENTER)).unwrap();
    feed(s, &with_context(point(5, 10, [1.0, 4.0, 1.25]), &box_ctx)).unwrap();
    let ask = feed(s, &text(6, 10, "SetAll")).unwrap();
    assert_eq!(ask.prompt, "New radius for all handles <1>:");
    let set = feed(s, &text(7, 10, "2")).unwrap();
    assert_eq!(set.message, "FilletEdge: all handles radius 2");
    assert!(set.prompt.contains("  SetAll  "), "{}", set.prompt);
    assert_eq!(
        bevel_state(s).unwrap().edges,
        [[1.0, 2.0, 2.0], [3.0, 2.0, 2.0]]
    );
    let bad = feed(s, &text(8, 10, "SetAll=-1")).unwrap();
    assert_eq!(
        bad.message,
        "FilletEdge: the radius must be positive and finite (got -1)"
    );
    for (i, (typed, message)) in [
        (
            "AddHandle",
            "FilletEdge: the AddHandle option is not implemented yet",
        ),
        (
            "CopyHandle",
            "FilletEdge: the CopyHandle option is not implemented yet",
        ),
        (
            "LinkHandles=Yes",
            "FilletEdge: LinkHandles=Yes is not implemented yet -- kept No",
        ),
        (
            "RailType=DistFromEdge",
            "FilletEdge: RailType=DistFromEdge is not implemented yet -- kept RollingBall",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let r = feed(s, &text(9 + i as u64, 10, typed)).unwrap();
        assert_eq!(r.message, message);
        assert!(
            r.prompt.contains("LinkHandles=No  RailType=RollingBall"),
            "{}",
            r.prompt
        );
    }
    assert_eq!(
        bevel_state(s).unwrap().edges,
        [[1.0, 2.0, 2.0], [3.0, 2.0, 2.0]]
    );
    let eff = feed(s, &input(20, 10, INPUT_ENTER)).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 26));
    assert_eq!(
        effect_points(s, 20, eff.effect).unwrap()[1..],
        [[1.0, 2.0, 2.0], [3.0, 2.0, 2.0]]
    );
    nc_session_destroy(s);
}

/// ChamferEdge has no SetAll: the FilletEdge handle options leave it unchanged.
#[test]
fn chamfer_edge_has_no_fillet_handle_options() {
    let (s, _) = create_command(25, 3, ptr::null());
    let r = feed(s, &text(1, 3, "SetAll")).unwrap();
    assert!(
        r.message.starts_with("ChamferEdge: select an edge"),
        "{}",
        r.message
    );
    nc_session_destroy(s);
}

#[test]
fn chamfer_edge_trim_and_join_no_and_endpoint_phase_refusal() {
    let cube_sel = ["Cube"];
    let cube_refs = refs(&cube_sel);
    let cube_ctx = top(&cube_refs);

    let (s, first) = create_command(25, 3, ptr::null());
    assert_eq!(
        first.prompt,
        "Select edges to chamfer. Press Enter when done ( ShowChamferDistance=Yes  NextChamferDistance=1  ChainEdges  FaceEdges  PreviousEdgeSelection  Preview=No  Edit ):"
    );
    feed(s, &text(1, 3, "NextChamferDistance=0.75")).unwrap();
    feed(s, &with_context(point(2, 3, [2.0, 1.0, 0.0]), &cube_ctx)).unwrap();
    let handles = feed(s, &input(3, 3, INPUT_ENTER)).unwrap();
    assert_eq!(
        handles.prompt,
        "Select chamfer distance handle to edit. Press Enter when done ( ShowChamferDistance=Yes  Preview=No  TrimAndJoin=Yes  SelectEdges ):"
    );
    // Independent endpoint handles do not belong to ChamferEdge.
    let bad_end = feed(s, &with_context(point(4, 3, [2.0, 3.0, 0.4]), &cube_ctx)).unwrap();
    assert_eq!(
        bad_end.message,
        "ChamferEdge: handle does not belong to the current phase"
    );
    let ok_scalar = feed(s, &with_context(point(5, 3, [2.0, 2.0, 0.4]), &cube_ctx)).unwrap();
    assert_eq!(ok_scalar.message, "ChamferEdge: distance 0.4");

    let tj = feed(s, &text(6, 3, "TrimAndJoin=No")).unwrap();
    assert_eq!(tj.message, "ChamferEdge: TrimAndJoin=No");

    let eff = feed(s, &input(7, 3, INPUT_ENTER)).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 27));
    assert_eq!(eff.point, [0.75, 4.0, 1.0]);
    assert_eq!(effect_names(s, 7, eff.effect).unwrap(), ["Cube"]);
    assert_eq!(
        effect_points(s, 7, eff.effect).unwrap(),
        [[0.75, 4.0, 1.0], [2.0, 0.4, 0.4]]
    );
    let done = resolve(
        s,
        &outcome(7, eff.effect, 4, OUTCOME_APPLIED, "Chamfered_1"),
    )
    .unwrap();
    assert_eq!(
        (done.transition, done.message.as_str()),
        (
            3,
            "Chamfered 1 edge(s) of Cube at distance 0.4: Chamfered_1"
        )
    );
    nc_session_destroy(s);
}

#[test]
fn fillet_and_chamfer_kernel_refusal_surfaces_as_failed_at_base_revision() {
    let box_sel = ["Box"];
    let box_refs = refs(&box_sel);
    let box_ctx = top(&box_refs);

    let (s, _) = create_command(24, 7, ptr::null());
    feed(s, &with_context(point(1, 7, [1.0, 1.0, 0.0]), &box_ctx)).unwrap();
    feed(s, &input(2, 7, INPUT_ENTER)).unwrap();
    let eff = feed(s, &input(3, 7, INPUT_ENTER)).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 26));

    // A failed outcome MUST stay at base revision (no partial publication).
    assert_eq!(
        resolve(
            s,
            &outcome(3, eff.effect, 8, OUTCOME_FAILED, "radius too large")
        )
        .unwrap_err(),
        MALFORMED
    );
    let failed = resolve(
        s,
        &outcome(
            3,
            eff.effect,
            7,
            OUTCOME_FAILED,
            "radius exceeds adjacent face",
        ),
    )
    .unwrap();
    assert_eq!(
        (failed.transition, failed.message.as_str()),
        (
            5,
            "FilletEdge: unable to fillet Box at radius 1 -- radius exceeds adjacent face. Nothing was changed."
        )
    );
    nc_session_destroy(s);

    // Cancelled outcome at base revision.
    let (s, _) = create_command(25, 2, ptr::null());
    feed(s, &with_context(point(1, 2, [1.0, 1.0, 0.0]), &box_ctx)).unwrap();
    feed(s, &input(2, 2, INPUT_ENTER)).unwrap();
    let eff = feed(s, &input(3, 2, INPUT_ENTER)).unwrap();
    let cancelled = resolve(s, &outcome(3, eff.effect, 2, OUTCOME_CANCELLED, "")).unwrap();
    assert_eq!(
        (cancelled.transition, cancelled.message.as_str()),
        (4, "ChamferEdge cancelled")
    );
    nc_session_destroy(s);
}

struct Bevel {
    rec: BevelStateRecord,
    edges: Vec<[f64; 3]>,
}

fn bevel_state(s: SessionHandle) -> Result<Bevel, i32> {
    let mut edges = vec![[f64::NAN; 3]; 8];
    let mut rec = BevelStateRecord {
        version: ABI_VERSION,
        size: size_of::<BevelStateRecord>() as u32,
        phase: u32::MAX,
        pick: u32::MAX,
        pending_option: u32::MAX,
        flags: u32::MAX,
        continuity: u32::MAX,
        direction: u32::MAX,
        edge_count: u32::MAX,
        reserved: 0,
        next_size: f64::NAN,
        angle_tolerance: f64::NAN,
        gap_tolerance: f64::NAN,
        edges: edges.as_mut_ptr(),
        edges_capacity: edges.len(),
    };
    match unsafe { nc_session_bevel_state(s, &mut rec) } {
        OK => {
            edges.truncate(rec.edge_count as usize);
            Ok(Bevel { rec, edges })
        }
        status => Err(status),
    }
}

/// `(phase, pick, flags)`.
fn bevel_mode(s: SessionHandle) -> (u32, u32, u32) {
    let b = bevel_state(s).unwrap().rec;
    (b.phase, b.pick, b.flags)
}

const SHOW_TRIM_AUTO: u32 = 1 | 4 | 8;

#[test]
fn bevel_chain_options_live_in_the_session_and_fall_back_to_the_document() {
    for (cmd_id, name) in [(24, "FilletEdge"), (25, "ChamferEdge")] {
        let (s, _) = create_command(cmd_id, 0, ptr::null());
        assert_eq!(bevel_mode(s), (0, 0, SHOW_TRIM_AUTO));
        let opened = feed(s, &text(1, 0, "ChainEdges")).unwrap();
        assert_eq!(
            opened.message,
            format!("{name}: AutoChain=Yes, ChainContinuity=Tangency, Direction=Both -- pick an edge to add its chain")
        );
        assert!(opened.prompt.contains("AutoChain=Yes") && opened.prompt.contains("GapTolerance"));
        // The document's tolerances fill only what the user has not set.
        feed(s, &text(2, 0, "AngleTolerance=5")).unwrap();
        feed(s, &point(3, 0, [0.0, 10.0, 1.0])).unwrap();
        feed(s, &point(4, 0, [0.0, 11.0, 0.001])).unwrap();
        let st = bevel_state(s).unwrap().rec;
        assert_eq!(st.flags, SHOW_TRIM_AUTO | 32 | 64 | 128);
        assert_eq!((st.angle_tolerance, st.gap_tolerance), (5.0, 0.001));
        for (request, line, message) in [
            (5, "AngleTolerance=200", "AngleTolerance must be between 0 and 180 degrees (got 200); the document value is used"),
            (6, "GapTolerance=-1", "GapTolerance must be zero or positive (got -1); the document value is used"),
            (7, "ChainContinuity=Position", "ChainContinuity=Position"),
            (8, "ChainContinuity=Curvature", "ChainContinuity=Curvature is not implemented yet -- kept Position"),
            (9, "Direction=Forward", "Direction=Forward"),
            (10, "AutoChain=No", "AutoChain=No"),
        ] {
            let seen = feed(s, &text(request, 0, line)).unwrap();
            assert_eq!(seen.message, format!("{name}: {message}"));
        }
        let st = bevel_state(s).unwrap().rec;
        assert_eq!((st.flags, st.continuity, st.direction), (1 | 4 | 32, 0, 0));
        // Entering another pick mode closes the chain options.
        feed(s, &text(11, 0, "FaceEdges")).unwrap();
        assert_eq!(bevel_mode(s), (0, 1, 1 | 4));
        nc_session_destroy(s);
    }
}

#[test]
fn bevel_face_and_previous_queries_take_the_hosts_edges_back() {
    let sel = ["Box"];
    let refs_ = refs(&sel);
    let ctx = top(&refs_);
    let (s, _) = create_command(24, 0, ptr::null());
    let refused = feed(s, &point(1, 0, [0.0, 7.0, 0.0])).unwrap();
    assert_eq!(refused.message, "FilletEdge: no edge query is open");
    let face = feed(s, &text(2, 0, "FaceEdges")).unwrap();
    assert_eq!(face.message, "FilletEdge: pick a face to select its edges");
    assert_eq!(
        face.prompt,
        "Select face whose edges to fillet. Press Enter when done ( ShowRadius=Yes  NextRadius=1  Preview=No ):"
    );
    feed(s, &with_context(point(3, 0, [5.0, 1.0, 0.0]), &ctx)).unwrap();
    feed(s, &with_context(point(4, 0, [7.0, 1.0, 0.0]), &ctx)).unwrap();
    feed(s, &point(5, 0, [0.0, 7.0, 0.0])).unwrap();
    assert_eq!(bevel_mode(s), (0, 0, SHOW_TRIM_AUTO));
    assert_eq!(
        bevel_state(s).unwrap().edges,
        [[5.0, 1.0, 1.0], [7.0, 1.0, 1.0]]
    );

    let previous = feed(s, &text(6, 0, "PreviousEdgeSelection")).unwrap();
    assert_eq!((previous.transition, previous.message.as_str()), (1, ""));
    assert_eq!(bevel_mode(s).1, 3);
    feed(s, &point(7, 0, [0.0, 7.0, 0.0])).unwrap();
    // Enter leaves an open face query instead of closing the selection.
    feed(s, &text(8, 0, "FaceEdges")).unwrap();
    let back = feed(s, &input(9, 0, INPUT_ENTER)).unwrap();
    assert_eq!(back.message, "FilletEdge: returned to edge selection");
    assert_eq!(bevel_mode(s), (0, 0, SHOW_TRIM_AUTO));
    // None of the modes opens from EDIT_HANDLES.
    feed(s, &input(10, 0, INPUT_ENTER)).unwrap();
    for (request, mode) in [
        (11, "ChainEdges"),
        (12, "FaceEdges"),
        (13, "PreviousEdgeSelection"),
        (14, "Edit"),
    ] {
        let seen = feed(s, &text(request, 0, mode)).unwrap();
        assert_eq!(seen.message, "FilletEdge: choose SelectEdges first");
        assert_eq!(bevel_mode(s), (1, 0, SHOW_TRIM_AUTO));
    }
    nc_session_destroy(s);
}

#[test]
fn bevel_edit_rebuilds_the_recipes_laws_and_publishes_in_place() {
    let sel = ["Filleted_1"];
    let refs_ = refs(&sel);
    let ctx = top(&refs_);
    let (s, _) = create_command(24, 4, ptr::null());
    let early = feed(s, &with_context(point(1, 4, [0.0, 8.0, 0.5]), &ctx)).unwrap();
    assert_eq!(early.message, "FilletEdge: choose Edit first");
    let ask = feed(s, &text(2, 4, "Edit")).unwrap();
    assert_eq!(ask.message, "FilletEdge: select a filleted solid to edit");
    assert_eq!(ask.prompt, "Select filleted object to edit:");
    let edge_first = feed(s, &with_context(point(3, 4, [1.0, 1.0, 0.0]), &ctx)).unwrap();
    assert_eq!(
        edge_first.message,
        "FilletEdge: choose the solid to edit first"
    );
    let cancelled = feed(s, &input(4, 4, INPUT_ENTER)).unwrap();
    assert_eq!(
        cancelled.message,
        "FilletEdge: edit cancelled; select edges to fillet"
    );
    feed(s, &text(5, 4, "Edit")).unwrap();
    feed(s, &with_context(point(6, 4, [0.0, 8.0, 0.5]), &ctx)).unwrap();
    feed(s, &with_context(point(7, 4, [1.0, 1.0, 0.0]), &ctx)).unwrap();
    feed(s, &with_context(point(8, 4, [2.0, 1.0, 0.0]), &ctx)).unwrap();
    feed(s, &with_context(point(9, 4, [2.0, 6.0, 0.75]), &ctx)).unwrap();
    // The edge count must be the one the host fed.
    assert_eq!(
        feed(s, &with_context(point(10, 4, [0.0, 9.0, 3.0]), &ctx)).unwrap_err(),
        MALFORMED
    );
    let editing = feed(s, &with_context(point(10, 4, [0.0, 9.0, 2.0]), &ctx)).unwrap();
    assert_eq!(
        editing.message,
        "Editing Filleted_1 (2 edge(s)); edit radius handles or press Enter to accept"
    );
    assert_eq!(bevel_mode(s), (1, 0, SHOW_TRIM_AUTO | 16));
    let trim = feed(s, &text(11, 4, "TrimAndJoin=No")).unwrap();
    assert_eq!(
        trim.message,
        "FilletEdge: TrimAndJoin=No is not supported while editing an existing solid bevel in place"
    );
    let eff = feed(s, &input(12, 4, INPUT_ENTER)).unwrap();
    assert_eq!((eff.transition, eff.effect_kind), (2, 26));
    assert_eq!(effect_names(s, 12, eff.effect).unwrap(), ["Filleted_1"]);
    assert_eq!(
        effect_points(s, 12, eff.effect).unwrap(),
        [[0.5, 7.0, 2.0], [1.0, 0.5, 0.5], [2.0, 0.5, 0.75]]
    );
    nc_session_destroy(s);
}

#[test]
fn bevel_state_and_operations_refuse_what_no_host_sends() {
    let sel = ["Box"];
    let refs_ = refs(&sel);
    let ctx = top(&refs_);
    assert_eq!(
        unsafe { nc_session_bevel_state(SessionHandle::default(), ptr::null_mut()) },
        MALFORMED
    );
    let (pt, _) = create_command(1, 0, ptr::null());
    assert_eq!(bevel_state(pt).err(), Some(UNSUPPORTED));
    nc_session_destroy(pt);
    assert_eq!(bevel_state(pt).err(), Some(STALE));

    let (s, _) = create_command(25, 0, ptr::null());
    for bad in [
        [0.0, 1.0, 0.0],  // an edge operation without an edge
        [1.5, 1.0, 0.0],  // not an edge id
        [1.0, 0.0, 0.0],  // no operation
        [1.0, 2.5, 1.0],  // not an operation
        [1.0, 12.0, 0.0], // unknown operation
        [1.0, 7.0, 0.0],  // a whole-session operation naming an edge
        [0.0, 10.0, 181.0],
    ] {
        assert_eq!(
            feed(s, &with_context(point(1, 0, bad), &ctx)).unwrap_err(),
            MALFORMED,
            "{bad:?}"
        );
    }
    assert_eq!(
        feed(s, &point(1, 0, [1.0, 1.0, 0.0])).unwrap_err(),
        MALFORMED,
        "no owner"
    );
    feed(s, &with_context(point(1, 0, [1.0, 1.0, 0.0]), &ctx)).unwrap();
    feed(s, &with_context(point(2, 0, [2.0, 1.0, 0.0]), &ctx)).unwrap();
    // A chamfer has one distance per edge: a half-pair cannot enter its law.
    for (request, op) in [(3, 3.0), (4, 4.0), (5, 5.0), (6, 6.0)] {
        let seen = feed(s, &with_context(point(request, 0, [1.0, op, 0.4]), &ctx)).unwrap();
        assert_eq!(
            seen.message,
            "ChamferEdge: handle does not belong to the current phase"
        );
    }
    assert_eq!(
        bevel_state(s).unwrap().edges,
        [[1.0, 1.0, 1.0], [2.0, 1.0, 1.0]]
    );
    // CAPACITY reports the count and writes no row.
    let mut one = [[f64::NAN; 3]; 1];
    let mut rec = bevel_state(s).unwrap().rec;
    rec.edges = one.as_mut_ptr();
    rec.edges_capacity = 1;
    assert_eq!(unsafe { nc_session_bevel_state(s, &mut rec) }, CAPACITY);
    assert_eq!(rec.edge_count, 2);
    assert!(one[0][0].is_nan());
    rec.reserved = 1;
    assert_eq!(unsafe { nc_session_bevel_state(s, &mut rec) }, MALFORMED);

    let hist = feed(s, &text(7, 0, "History")).unwrap();
    assert_eq!(hist.message, "ChamferEdge: History is not implemented yet");
    let free = feed(s, &text(8, 0, "0,0,0")).unwrap();
    assert_eq!(
        free.message,
        "ChamferEdge: select an edge in the viewport; whole-object and point input are not accepted"
    );
    // A pick while a size is being typed is taken; the sub-prompt stays.
    feed(s, &text(9, 0, "NextChamferDistance")).unwrap();
    feed(s, &with_context(point(10, 0, [3.0, 1.0, 0.0]), &ctx)).unwrap();
    assert_eq!(bevel_state(s).unwrap().rec.pending_option, 2);
    feed(s, &text(11, 0, "0.25")).unwrap();
    let st = bevel_state(s).unwrap();
    assert_eq!(
        (st.rec.pending_option, st.rec.next_size, st.edges.len()),
        (0, 0.25, 3)
    );
    let esc = feed(s, &input(12, 0, INPUT_CANCEL)).unwrap();
    assert_eq!(
        (esc.transition, esc.message.as_str()),
        (4, "ChamferEdge cancelled")
    );
    nc_session_destroy(s);
}

/// Scale2D (36), Scale1D (37) and Rotate3D (38): matrices bitwise equal to the Python
/// classes' `_compute` (commands.py Scale2DCmd / Scale1DCmd / Rotate3DCmd, evaluated by the
/// Blender Python with the same native cplane core) and the same refusals.
#[test]
fn scale2d_scale1d_rotate3d_matrices_are_pythons_exactly() {
    type Case<'a> = (u32, &'a [&'a str], [[&'a str; 3]; 4]);
    let cases: [Case; 8] = [
        (
            36,
            &["1,2,0", "2.5"],
            [
                ["0x1.4p+1", ZERO, ZERO],
                [ZERO, "0x1.4p+1", ZERO],
                [ZERO, ZERO, ONE],
                ["-0x1.8p+0", "-0x1.8p+1", ZERO],
            ],
        ),
        // Reference distances are measured in the CPlane: (3,2,5) is 2 from the base there.
        (
            36,
            &["1,2,0", "3,2,5", "1,5,9"],
            [
                ["0x1.8p+0", ZERO, ZERO],
                [ZERO, "0x1.8p+0", ZERO],
                [ZERO, ZERO, ONE],
                ["-0x1.0p-1", "-0x1.0p+0", ZERO],
            ],
        ),
        (
            36,
            &["1,2,0", "3,2,5", "7"],
            [
                ["0x1.cp+1", ZERO, ZERO],
                [ZERO, "0x1.cp+1", ZERO],
                [ZERO, ZERO, ONE],
                ["-0x1.4p+1", "-0x1.4p+2", ZERO],
            ],
        ),
        (
            37,
            &["1,2,0", "2.5", "4,6,1"],
            [
                [
                    "0x1.84ec4ec4ec4edp+0",
                    "0x1.6276276276277p-1",
                    "0x1.6276276276277p-3",
                ],
                [
                    "0x1.6276276276277p-1",
                    "0x1.ec4ec4ec4ec50p+0",
                    "0x1.d89d89d89d89fp-3",
                ],
                [
                    "0x1.6276276276277p-3",
                    "0x1.d89d89d89d89fp-3",
                    "0x1.0ec4ec4ec4ec5p+0",
                ],
                [
                    "-0x1.e762762762764p+0",
                    "-0x1.44ec4ec4ec4eep+1",
                    "-0x1.44ec4ec4ec4edp-1",
                ],
            ],
        ),
        // The new size is measured ALONG base -> first reference (6,7,1) -> 5.
        (
            37,
            &["1,2,0", "3,2,0", "6,7,1"],
            [
                ["0x1.4p+1", ZERO, ZERO],
                [ZERO, ONE, ZERO],
                [ZERO, ZERO, ONE],
                ["-0x1.8p+0", ZERO, ZERO],
            ],
        ),
        // Typing 0 flattens along the direction (the help); ZAxis answers the direction.
        (
            37,
            &["1,2,0", "0", "ZAxis"],
            [
                [ONE, ZERO, ZERO],
                [ZERO, ONE, ZERO],
                [ZERO, ZERO, ZERO],
                [ZERO, ZERO, ZERO],
            ],
        ),
        (
            38,
            &["1,1,0", "2,3,4", "131"],
            [
                [
                    "-0x1.2786a31ec7cc9p-1",
                    "0x1.a20a3f841c525p-1",
                    "-0x1.c8ddbe970d800p-7",
                ],
                [
                    "-0x1.0088ebb1278fdp-1",
                    "-0x1.5ccb488120755p-2",
                    "0x1.97550d0c92015p-1",
                ],
                [
                    "0x1.4a261ea045bb1p-1",
                    "0x1.dd60847e8211ap-2",
                    "0x1.361e57384e0cfp-1",
                ],
                [
                    "0x1.0a03e3b3fbd72p+1",
                    "0x1.0c5b64bc73e86p-1",
                    "-0x1.9031961235cb5p-1",
                ],
            ],
        ),
        (
            38,
            &["1,1,0", "2,3,4", "5,0,0", "0,5,1"],
            [
                [
                    "-0x1.1b36fdcecc52bp-1",
                    "0x1.aa4b9436f2282p-1",
                    "-0x1.cb0154f8bfeb0p-6",
                ],
                [
                    "-0x1.0b4094a72fb12p-1",
                    "-0x1.47dd7c45f4f2fp-2",
                    "0x1.94c7843b49292p-1",
                ],
                [
                    "0x1.4c6e09c74aed4p-1",
                    "0x1.cec8f40781659p-2",
                    "0x1.3932408c4ceb7p-1",
                ],
                [
                    "0x1.099de49d7f00fp+1",
                    "0x1.f34653d810a2cp-2",
                    "-0x1.866f79938329cp-1",
                ],
            ],
        ),
    ];
    for (command, lines, want) in cases {
        let (s, e) = transform(command, lines);
        assert_eq!(
            (e.transition, e.effect_kind),
            (2, 10),
            "{command} {lines:?}"
        );
        let points = effect_points(s, e.request, e.effect).unwrap();
        let bits = |v: &[[f64; 3]]| v.iter().flatten().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(
            bits(&points[..4]),
            bits(&columns(want)),
            "{command} {lines:?}"
        );
        assert_eq!(effect_names(s, e.request, e.effect).unwrap(), ["P"]);
        let defining = if command == 38 { 2 } else { 0 };
        assert_eq!(
            points.len(),
            4 + defining,
            "Rotate3D's axis ends follow the matrix"
        );
        let done = resolve(s, &outcome(e.request, e.effect, 3, OUTCOME_APPLIED, "1")).unwrap();
        let verb = if command == 38 { "Rotated" } else { "Scaled" };
        assert_eq!(
            (done.transition, done.message),
            (3, format!("{verb} 1 object(s)"))
        );
        nc_session_destroy(s);
    }
    // Refusals end the command with Python's words and no effect.
    for (command, lines, message) in [
        (
            36,
            &["1,2,0", "0"][..],
            "Scale2D: a scale factor of 0 would flatten the objects to a line",
        ),
        (
            36,
            &["1,2,0", "1,2,7", "3,3,0"][..],
            "Scale2D: the first reference point is at the base point",
        ),
        (
            37,
            &["1,2,0", "2", "1,2,0"][..],
            "Scale1D: the direction point is at the base point",
        ),
        (
            38,
            &["1,1,0", "1,1,0", "30"][..],
            "Rotate3D: the two ends of the rotation axis are the same point",
        ),
        (
            38,
            &["0,0,0", "0,0,1", "0,0,5", "1,0,0"][..],
            "Rotate3D: a reference point lies on the rotation axis",
        ),
    ] {
        let (s, e) = transform(command, lines);
        assert_eq!(
            (e.transition, e.message.as_str()),
            (4, message),
            "{lines:?}"
        );
        nc_session_destroy(s);
    }
}

#[test]
fn scale1d_direction_step_rotate3d_modes_and_copies_match_python() {
    let selected = ["P"];
    let r = refs(&selected);
    let ctx = top(&r);
    // Scale1D: the axes appear only at "Scale direction"; elsewhere they say where they belong.
    let (s, begin) = create_command(37, 3, &ctx);
    assert_eq!(
        begin.prompt,
        "Base point. Press Enter for automatic. ( Copy=No  Rigid=No  SubCrv ):"
    );
    let early = feed(s, &with_context(text(1, 3, "XAxis"), &ctx)).unwrap();
    assert_eq!(
        (early.transition, early.message.as_str()),
        (1, "Scale1D: XAxis answers the scale direction prompt")
    );
    feed(s, &with_context(text(2, 3, "1,2,0"), &ctx)).unwrap();
    // Enter takes the factor default 1 (the host substitutes its sticky factor as text).
    let direction = feed(s, &input(3, 3, INPUT_ENTER)).unwrap();
    assert_eq!(
        (direction.transition, direction.prompt.as_str()),
        (
            1,
            "Scale direction ( Copy=No  Rigid=No  SubCrv  XAxis  YAxis  ZAxis ):"
        )
    );
    let cancel = feed(s, &input(4, 3, INPUT_ENTER)).unwrap();
    assert_eq!(
        (cancel.transition, cancel.message.as_str()),
        (4, "Scale1D cancelled")
    );
    nc_session_destroy(s);
    // A reference point asks for a second reference (number or point), not a direction.
    let (s, second) = transform(37, &["1,2,0", "3,2,0"]);
    assert_eq!(
        second.prompt,
        "Second reference point ( Copy=No  Rigid=No  SubCrv ):"
    );
    let e = feed(s, &with_context(text(3, 3, "4"), &ctx)).unwrap();
    assert_eq!((e.transition, e.effect_kind), (2, 10));
    assert_eq!(
        effect_points(s, e.request, e.effect).unwrap()[0],
        [2.0, 0.0, 0.0],
        "a typed new size 4 over a reference of 2 doubles along X"
    );
    nc_session_destroy(s);
    // Copy and Rigid select the same effect kinds as Scale; copies say "Scaled".
    let (s, e) = transform(36, &["Copy", "1,2,0", "2"]);
    assert_eq!((e.transition, e.effect_kind), (2, 11));
    let done = resolve(
        s,
        &outcome(e.request, e.effect, 4, OUTCOME_APPLIED, "Scale2D1"),
    )
    .unwrap();
    assert_eq!(done.message, "Scaled 1 copy(ies): Scale2D1");
    nc_session_destroy(s);
    let (s, e) = transform(37, &["Rigid", "1,2,0", "2", "XAxis"]);
    assert_eq!((e.transition, e.effect_kind), (2, 13));
    nc_session_destroy(s);
    let (s, e) = transform(38, &["Copy", "1,1,0", "2,3,4", "90"]);
    assert_eq!((e.transition, e.effect_kind), (2, 11));
    let done = resolve(
        s,
        &outcome(e.request, e.effect, 4, OUTCOME_APPLIED, "Rotate3D1"),
    )
    .unwrap();
    assert_eq!(done.message, "Rotated 1 copy(ies): Rotate3D1");
    nc_session_destroy(s);

    // Rotate3D prompts and modes (MEASURED Rotate3DCmd.on_mode / subcrv_refusal).
    let (s, begin) = create_command(38, 3, &ctx);
    assert_eq!(
        begin.prompt,
        "Start of rotation axis ( Copy=No  SurfaceNormal  UseLastAxis  SubCrv ):"
    );
    let no_history = feed(s, &with_context(text(1, 3, "UseLastAxis"), &ctx)).unwrap();
    assert_eq!(
        no_history.message,
        "Rotate3D: there is no previous rotation axis yet"
    );
    let subcrv = feed(s, &with_context(text(2, 3, "SubCrv"), &ctx)).unwrap();
    assert_eq!(
        (subcrv.transition, subcrv.message.as_str()),
        (1, "Rotate3D: SubCrv is not implemented yet (Rotate3D transforms document objects rather than an ephemeral sub-curve)")
    );
    // SurfaceNormal at the axis prompt is the host's: an exact surface normal.
    assert_eq!(
        feed(s, &with_context(text(3, 3, "SurfaceNormal"), &ctx)).err(),
        Some(UNSUPPORTED)
    );
    nc_session_destroy(s);
    let (s, end) = transform(38, &["1,1,0"]);
    assert_eq!(
        end.prompt,
        "End of rotation axis ( Copy=No  SurfaceNormal  UseLastAxis  SubCrv ):"
    );
    let wrong = feed(s, &with_context(text(2, 3, "SurfaceNormal"), &ctx)).unwrap();
    assert_eq!(
        wrong.message,
        "Rotate3D: SurfaceNormal answers the rotation axis prompt"
    );
    let wrong = feed(s, &with_context(text(3, 3, "UseLastAxis"), &ctx)).unwrap();
    assert_eq!(
        wrong.message,
        "Rotate3D: UseLastAxis answers the rotation axis prompt"
    );
    feed(s, &with_context(text(4, 3, "2,3,4"), &ctx)).unwrap();
    let second = feed(s, &with_context(text(5, 3, "5,0,0"), &ctx)).unwrap();
    assert_eq!(
        (second.transition, second.prompt.as_str()),
        (
            1,
            "Second reference point ( Copy=No  SurfaceNormal  UseLastAxis  SubCrv ):"
        )
    );
    let cancel = feed(s, &input(6, 3, INPUT_CANCEL)).unwrap();
    assert_eq!(cancel.transition, 4, "Esc cancels with no effect");
    nc_session_destroy(s);
    // Relative input at the second reference is read from the FIRST reference point:
    // @-5,5,1 from (5,0,0) is (0,5,1), the same rotation as the absolute trace.
    let (s, rel) = transform(38, &["1,1,0", "2,3,4", "5,0,0", "@-5,5,1"]);
    let (t, abs) = transform(38, &["1,1,0", "2,3,4", "5,0,0", "0,5,1"]);
    assert_eq!((rel.transition, abs.transition), (2, 2));
    assert_eq!(
        effect_points(s, rel.request, rel.effect).unwrap(),
        effect_points(t, abs.request, abs.effect).unwrap()
    );
    nc_session_destroy(s);
    nc_session_destroy(t);
}

fn transform_preview(s: SessionHandle, cursor: [f64; 3]) -> Result<Option<Vec<[f64; 3]>>, i32> {
    let mut out = [[f64::NAN; 3]; 4];
    let mut present = u32::MAX;
    let status = unsafe { nc_session_transform_preview(s, &cursor, &mut out, &mut present) };
    if status != OK {
        return Err(status);
    }
    Ok((present == 1).then(|| out.to_vec()))
}

/// The live preview is the matrix the command would apply for that cursor: feeding the
/// cursor as the pick produces an effect whose matrix is bitwise the previewed one.
#[test]
fn transform_preview_is_the_matrix_the_pick_would_apply() {
    let _rotate = rotate_lock();
    let selected = ["P"];
    let r = refs(&selected);
    let ctx = top(&r);
    let bits = |v: &[[f64; 3]]| v.iter().flatten().map(|x| x.to_bits()).collect::<Vec<_>>();
    for (command, lines, cursor) in [
        (7, &["1,1,0"][..], [3.0, -2.0, 1.5]),
        (10, &["1,1,0", "2,1,0"][..], [1.0, 3.0, 0.0]),
        (11, &["1,2,0", "3,2,0"][..], [6.0, 2.5, 0.0]),
        (12, &["0.3,0.7,0"][..], [2.1, -1.9, 0.0]),
        (36, &["1,2,0", "3,2,5"][..], [1.0, 5.0, 9.0]),
        (37, &["1,2,0", "2.5"][..], [4.0, 6.0, 1.0]),
        (37, &["1,2,0", "3,2,0"][..], [6.0, 7.0, 1.0]),
        (38, &["1,1,0", "2,3,4", "5,0,0"][..], [0.0, 5.0, 1.0]),
    ] {
        let (s, last) = transform(command, lines);
        assert_eq!(last.transition, 1, "{command} {lines:?}");
        let preview = transform_preview(s, cursor)
            .unwrap()
            .unwrap_or_else(|| panic!("{command} {lines:?}: a preview"));
        let n = lines.len() as u64 + 1;
        let e = feed(s, &with_context(point(n, 3, cursor), &ctx)).unwrap();
        if command == 7 {
            // Move's TRANSLATE_OBJECTS carries the vector; the preview is its translation.
            assert_eq!((e.transition, e.effect_kind), (2, 7));
            assert_eq!(bits(&[e.point]), bits(&preview[3..]));
            assert_eq!(
                bits(&preview[..3]),
                bits(&[[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]])
            );
            nc_session_destroy(s);
            continue;
        }
        let kind = if command == 12 { 11 } else { 10 }; // Mirror copies by default
        assert_eq!(
            (e.transition, e.effect_kind),
            (2, kind),
            "{command} {lines:?}"
        );
        let applied = effect_points(s, e.request, e.effect).unwrap();
        assert_eq!(
            transform_preview(s, cursor).unwrap(),
            None,
            "no preview while the effect is pending"
        );
        assert_eq!(bits(&applied[..4]), bits(&preview), "{command} {lines:?}");
        nc_session_destroy(s);
    }
    // Copy previews the translation from the FROM point at every TO pick.
    let (s, _) = transform(9, &["1,1,0"]);
    assert_eq!(
        transform_preview(s, [4.0, 5.0, 6.0]).unwrap().unwrap()[3],
        [3.0, 4.0, 6.0]
    );
    feed(s, &with_context(text(2, 3, "2,2,0"), &ctx)).unwrap();
    assert_eq!(
        transform_preview(s, [4.0, 5.0, 6.0]).unwrap().unwrap()[3],
        [3.0, 4.0, 6.0],
        "still from the FROM point after a placed copy"
    );
    // The placed copy is a collected TO point for the host's rubber band.
    assert_eq!(
        preview_points(s).unwrap(),
        [[1.0, 1.0, 0.0], [2.0, 2.0, 0.0]]
    );
    let e = feed(s, &input(3, 3, INPUT_ENTER)).unwrap();
    assert_eq!(e.transition, 2);
    assert_eq!(
        transform_preview(s, [4.0, 5.0, 6.0]).unwrap(),
        None,
        "no preview while Copy's effect is pending"
    );
    nc_session_destroy(s);
    // Nothing to preview: an anchor step, a first reference point, the axis end, a
    // refused answer (the reference at the base), and a pending option value.
    for (command, lines, cursor) in [
        (10, &[][..], [1.0, 1.0, 0.0]),
        (10, &["1,1,0"][..], [3.0, 1.0, 0.0]),
        (38, &["1,1,0"][..], [2.0, 3.0, 4.0]),
        (11, &["1,2,0", "3,2,0"][..], [1.0, 2.0, 0.0]),
        (7, &[][..], [1.0, 1.0, 0.0]),
    ] {
        let (s, _) = if lines.is_empty() {
            create_command(command, 3, &ctx)
        } else {
            transform(command, lines)
        };
        assert_eq!(
            transform_preview(s, cursor).unwrap(),
            None,
            "{command} {lines:?}"
        );
        nc_session_destroy(s);
    }
    // Not a transform command; a non-finite cursor; a finished session.
    let (s, _) = create_command(8, 3, &ctx);
    assert_eq!(transform_preview(s, [0.0; 3]), Err(UNSUPPORTED));
    nc_session_destroy(s);
    let (s, _) = transform(10, &["1,1,0"]);
    assert_eq!(transform_preview(s, [f64::NAN, 0.0, 0.0]), Err(MALFORMED));
    feed(s, &input(2, 3, INPUT_CANCEL)).unwrap();
    assert_eq!(transform_preview(s, [0.0; 3]), Err(CLOSED));
    nc_session_destroy(s);
}

fn preview_points(s: SessionHandle) -> Result<Vec<[f64; 3]>, i32> {
    let mut buffer = [[0.0; 3]; 16];
    let mut record = points_record(0, 0, &mut buffer);
    let status = unsafe { nc_session_preview_points(s, &mut record) };
    if status != OK {
        return Err(status);
    }
    Ok(buffer[..record.count as usize].to_vec())
}

/// MEASURED (live): BooleanUnion offers MergeCoplanarFaces=Yes (what the exact union does);
/// No is refused by name and the option stays Yes.
#[test]
fn boolean_union_merge_coplanar_faces_no_is_refused() {
    let (s, _) = create_bool(20, 10, &[]);
    let merge = feed(s, &text(1, 10, "MergeCoplanarFaces=No")).unwrap();
    assert_eq!(
        (merge.transition, merge.message.as_str()),
        (
            1,
            "BooleanUnion: MergeCoplanarFaces=No is not implemented yet"
        )
    );
    assert_eq!(
        merge.prompt,
        "Select surfaces or polysurfaces to union ( DeleteInput=Yes  MergeCoplanarFaces=Yes ):"
    );
    nc_session_destroy(s);
}
