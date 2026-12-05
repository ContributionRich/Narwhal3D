//! #206 controller C ABI: the returned-action loop Python drives. One process-wide
//! request stack, so every check runs under one lock.
use narwhal_command_core::*;
use std::mem::size_of;
use std::ptr;
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());

struct Out {
    text: Vec<u8>,
    key: Vec<u8>,
    record: ControllerAction,
}

impl Out {
    fn new(capacity: usize) -> Box<Self> {
        let mut out = Box::new(Out {
            text: vec![0; capacity],
            key: vec![0; capacity],
            record: ControllerAction {
                version: ABI_VERSION,
                size: size_of::<ControllerAction>() as u32,
                kind: 0,
                executor: 0,
                nested: 0,
                reserved: 0,
                text: ptr::null_mut(),
                text_capacity: capacity,
                text_len: 0,
                key: ptr::null_mut(),
                key_capacity: capacity,
                key_len: 0,
            },
        });
        out.record.text = out.text.as_mut_ptr();
        out.record.key = out.key.as_mut_ptr();
        out
    }
    fn view(&self) -> (u32, String, String) {
        (
            self.record.kind,
            String::from_utf8(self.text[..self.record.text_len].to_vec()).unwrap(),
            String::from_utf8(self.key[..self.record.key_len].to_vec()).unwrap(),
        )
    }
}

fn begin(kind: u32, text: &str, rest: Option<&str>, active: bool) -> (i32, Box<Out>) {
    let mut out = Out::new(256);
    let request = ControllerRequest {
        version: ABI_VERSION,
        size: size_of::<ControllerRequest>() as u32,
        kind,
        active: u32::from(active),
        has_rest: u32::from(rest.is_some()),
        reserved: 0,
        text: text.as_ptr(),
        text_len: text.len(),
        rest: rest.unwrap_or("").as_ptr(),
        rest_len: rest.unwrap_or("").len(),
    };
    let status = unsafe { nc_controller_begin(&request, &mut out.record) };
    (status, out)
}

fn report_into(out: &mut Out, kind: u32, done: bool, gate: u32, text: &str) -> i32 {
    let outcome = ControllerOutcome {
        version: ABI_VERSION,
        size: size_of::<ControllerOutcome>() as u32,
        kind,
        done: u32::from(done),
        gate,
        reserved: 0,
        text: text.as_ptr(),
        text_len: text.len(),
    };
    unsafe { nc_controller_report(&outcome, &mut out.record) }
}

fn report(kind: u32, done: bool, gate: u32, text: &str) -> (i32, Box<Out>) {
    let mut out = Out::new(256);
    let status = report_into(&mut out, kind, done, gate, text);
    (status, out)
}

fn ack() -> (u32, String, String) {
    let (status, out) = report(OUTCOME_ACK, false, 0, "");
    assert_eq!(status, OK);
    out.view()
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn an_alias_line_is_a_dialog_check_a_create_and_token_by_token_feeds() {
    let _serial = lock();
    let (status, out) = begin(REQUEST_LINE, "zsa", None, false);
    assert_eq!(
        (status, out.view()),
        (OK, (ACTION_DIALOG, String::new(), "zoom".into()))
    );
    let (status, out) = report(OUTCOME_DIALOG_NOT_OPENED, false, 0, "");
    assert_eq!(status, OK);
    assert_eq!(out.view(), (ACTION_CREATE, String::new(), "zoom".into()));
    assert_eq!((out.record.executor, out.record.nested), (EXECUTOR_HOST, 0));
    assert_eq!(ack(), (ACTION_REPEAT, "zoom".into(), String::new()));
    assert_eq!(ack(), (ACTION_FEED, "All".into(), String::new()));
    let (_, out) = report(OUTCOME_STEP, false, 0, "");
    assert_eq!(out.view(), (ACTION_FEED, "Selected".into(), String::new()));
    let (_, out) = report(OUTCOME_STEP, true, 0, "Zoomed");
    assert_eq!(out.view(), (ACTION_LOG, "Zoomed".into(), String::new()));
    assert_eq!(ack().0, ACTION_CLEAR);
    assert_eq!(ack().0, ACTION_DONE);
    assert_eq!(
        report(OUTCOME_ACK, false, 0, "").0,
        STALE,
        "DONE closed the request"
    );
}

#[test]
fn outcomes_that_do_not_answer_the_action_are_refused_and_change_nothing() {
    let _serial = lock();
    let (_, out) = begin(REQUEST_LINE, "Move", None, false);
    assert_eq!(out.view().0, ACTION_DIALOG);
    assert_eq!(
        report(OUTCOME_ACK, false, 0, "").0,
        MALFORMED,
        "a dialog needs its result"
    );
    assert_eq!(report(OUTCOME_STEP, true, 0, "").0, MALFORMED);
    assert_eq!(report(99, false, 0, "").0, MALFORMED);
    assert_eq!(
        report(OUTCOME_GATE, false, 1 << 5, "").0,
        MALFORMED,
        "unknown gate bit"
    );
    assert_eq!(
        report(OUTCOME_REDELIVER, false, 0, "").0,
        MALFORMED,
        "nothing undelivered"
    );
    let (status, out) = report(OUTCOME_DIALOG_OPENED, false, 0, "");
    assert_eq!((status, out.view().0), (OK, ACTION_REPEAT));
    assert_eq!(ack().0, ACTION_DONE);
}

#[test]
fn a_small_buffer_keeps_the_action_for_redelivery() {
    let _serial = lock();
    let (_, out) = begin(REQUEST_LINE, "Bogus thing", None, false);
    assert_eq!(out.view().0, ACTION_LOG);
    // replay the same request with a 4-byte buffer
    assert_eq!(ack().0, ACTION_DONE);
    let mut small = Out::new(4);
    let text = "Bogus";
    let request = ControllerRequest {
        version: ABI_VERSION,
        size: size_of::<ControllerRequest>() as u32,
        kind: REQUEST_LINE,
        active: 0,
        has_rest: 0,
        reserved: 0,
        text: text.as_ptr(),
        text_len: text.len(),
        rest: ptr::null(),
        rest_len: 0,
    };
    assert_eq!(
        unsafe { nc_controller_begin(&request, &mut small.record) },
        CAPACITY
    );
    let line = "Unknown command: 'Bogus'  (type Help)";
    assert_eq!(small.record.text_len, line.len());
    let (status, out) = report(OUTCOME_REDELIVER, false, 0, "");
    assert_eq!(
        (status, out.view()),
        (OK, (ACTION_LOG, line.into(), String::new()))
    );
    assert_eq!(ack().0, ACTION_DONE);
}

#[test]
fn requests_nest_and_the_innermost_answers_first() {
    let _serial = lock();
    let (_, outer) = begin(REQUEST_START, "-Units", None, false);
    assert_eq!(outer.view(), (ACTION_CREATE, String::new(), "units".into()));
    // the outer command's creation runs a command line of its own
    let (_, inner) = begin(REQUEST_CANCEL, "Line", None, true);
    assert_eq!(
        inner.view(),
        (ACTION_LOG, "Line cancelled".into(), String::new())
    );
    assert_eq!(ack().0, ACTION_CLEAR);
    assert_eq!(ack().0, ACTION_DONE);
    // back to the outer request
    assert_eq!(ack(), (ACTION_REPEAT, "units".into(), String::new()));
    assert_eq!(ack().0, ACTION_BEGIN);
    let (_, out) = report(OUTCOME_RAISED, false, 0, "");
    assert_eq!(
        out.view().0,
        ACTION_DONE,
        "a raising begin leaves the command for the host"
    );
}

#[test]
fn a_nested_alias_restores_the_outer_command_and_a_raise_still_restores_it() {
    let _serial = lock();
    let (_, out) = begin(REQUEST_LINE, "ze", None, true);
    assert_eq!(out.view(), (ACTION_GATE, "ze".into(), "zoom".into()));
    let (_, out) = report(OUTCOME_GATE, false, 0, "");
    assert_eq!(out.view().0, ACTION_DIALOG);
    let (_, out) = report(OUTCOME_DIALOG_NOT_OPENED, false, 0, "");
    assert_eq!((out.view().0, out.record.nested), (ACTION_CREATE, 1));
    assert_eq!(
        ack(),
        (ACTION_FEED, "Extents".into(), String::new()),
        "no repeat while nested"
    );
    let (_, out) = report(OUTCOME_RAISED, false, 0, "");
    assert_eq!(out.view().0, ACTION_RESTORE);
    assert_eq!(
        ack(),
        (
            ACTION_LOG,
            "Zoom needs more input than a nested command can take; it was not run".into(),
            String::new()
        )
    );
    assert_eq!(ack().0, ACTION_DONE);

    // a gate that says the prompt takes the line hands it to the active command
    let (_, out) = begin(REQUEST_LINE, "ze", None, true);
    assert_eq!(out.view().0, ACTION_GATE);
    let (_, out) = report(OUTCOME_GATE, false, GATE_FREE_TEXT, "");
    assert_eq!(out.view(), (ACTION_FEED, "ze".into(), String::new()));
    let (_, out) = report(OUTCOME_BAD_INPUT, false, 0, "no");
    assert_eq!(
        out.view(),
        (ACTION_LOG, "Bad input: no".into(), String::new())
    );
    assert_eq!(ack().0, ACTION_CLEAR);
    assert_eq!(ack().0, ACTION_DONE);
}

#[test]
fn malformed_requests_and_the_depth_limit() {
    let _serial = lock();
    assert_eq!(begin(9, "x", None, false).0, MALFORMED);
    let mut out = Out::new(8);
    assert_eq!(
        unsafe { nc_controller_begin(ptr::null(), &mut out.record) },
        MALFORMED
    );
    let bytes = [0xffu8];
    let request = ControllerRequest {
        version: ABI_VERSION,
        size: size_of::<ControllerRequest>() as u32,
        kind: REQUEST_LINE,
        active: 0,
        has_rest: 0,
        reserved: 0,
        text: bytes.as_ptr(),
        text_len: 1,
        rest: ptr::null(),
        rest_len: 0,
    };
    assert_eq!(
        unsafe { nc_controller_begin(&request, &mut out.record) },
        MALFORMED
    );
    let mut opened = 0;
    loop {
        let (status, _) = begin(REQUEST_START, "-Units", None, false);
        if status == LIMIT {
            break;
        }
        assert_eq!(status, OK);
        opened += 1;
    }
    assert_eq!(opened, CONTROLLER_DEPTH);
    for _ in 0..opened {
        let (_, out) = report(OUTCOME_RAISED, false, 0, "");
        assert_eq!(out.view().0, ACTION_DONE);
    }
    assert_eq!(report(OUTCOME_ACK, false, 0, "").0, STALE);
}
