//! Contract tests through the exported C ABI. Expectations are written from the
//! measured Python `Point` protocol and the header, not from the engine source.
use narwhal_command_core::*;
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
    let mut b = Buffers::new(256);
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
    let result = unsafe { nc_session_create(&config(99, 0), &mut r) };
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
        (1, "Point to move from. Press Enter to use bounding box center ( Vertical  Normal  SubCrv ):")
    );
    let from = feed(s, &with_context(text(1, 3, "1,2,3"), &ctx)).unwrap();
    assert_eq!(
        (from.transition, from.prompt.as_str()),
        (1, "Point to move to ( Vertical  Normal  SubCrv ):")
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
    // Declared-only modes never look implemented and change nothing.
    let (s, _) = create_command(7, 0, &ctx);
    for (request, name) in [(1, "Normal"), (2, "SubCrv")] {
        let refused = feed(s, &with_context(text(request, 0, name), &ctx)).unwrap();
        assert_eq!(
            refused.message,
            format!("Move: the {name} option is not implemented yet")
        );
    }
    feed(s, &with_context(text(3, 0, "0,0,0"), &ctx)).unwrap();
    let e = feed(s, &with_context(text(4, 0, "-2.5"), &ctx)).unwrap();
    assert_eq!(
        e.transition, 1,
        "without Vertical a bare number is not a point"
    );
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
