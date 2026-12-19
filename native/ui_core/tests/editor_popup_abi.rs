//! Native C ABI tests for editor and popup behavior migrated from
//! `spike/test_ui_core_editor.py` and `spike/test_ui_core_popup.py` (#334).
//!
//! GPL-3.0-or-later.
//!
//! Drives the exported C ABI (`narwhal_editor_*` and `narwhal_popup_*`) directly
//! against `narwhal_ui_core`, including the frozen `host_ui31.json` slices
//! (`editor_adapter` 59 steps and `popup_metrics` stateful non-additive trace).

use narwhal_ui_core::{
    narwhal_editor_abi, narwhal_editor_close, narwhal_editor_edit, narwhal_editor_read, State,
};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::mem::size_of;

const HOST_UI31_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/host_ui31.json");

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PopupRequest {
    op: u32,
    value: u32,
    index: i64,
    x: f64,
    y: f64,
    scale: f64,
    source: u64,
    root_count: u64,
    title: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PopupReply {
    handle: u64,
    revision: u64,
    layout_revision: u64,
    panels: u64,
    action: i64,
    consumed: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PopupPanelState {
    start: u64,
    count: u64,
    parent: i64,
    selected: i64,
    rect: [f64; 4],
    body: [f64; 4],
    up: [f64; 4],
    down: [f64; 4],
    offset: f64,
    max_scroll: f64,
    width: f64,
    scrolling: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PopupRow {
    child_start: u64,
    child_count: u64,
    separator: u64,
}

type PopupMeasure = unsafe extern "C" fn(id: i64, kind: u32, size: f64, out: *mut f64) -> u32;

unsafe extern "C" {
    fn narwhal_popup_abi() -> u32;
    fn narwhal_popup_destroy(handle: u64) -> u32;
    fn narwhal_popup_apply(
        handle: u64,
        request: *const PopupRequest,
        request_bytes: usize,
        key: *const u8,
        key_len: usize,
        rows: *const PopupRow,
        row_count: usize,
        measure: Option<PopupMeasure>,
        output: *mut PopupReply,
        output_bytes: usize,
    ) -> u32;
    fn narwhal_popup_panel(
        handle: u64,
        revision: u64,
        depth: usize,
        output: *mut PopupPanelState,
        output_bytes: usize,
    ) -> u32;
    fn narwhal_popup_rows(
        handle: u64,
        revision: u64,
        depth: usize,
        start: usize,
        output: *mut [f64; 4],
        count: usize,
    ) -> u32;
    fn narwhal_popup_guards(
        handle: u64,
        revision: u64,
        output: *mut u8,
        capacity: usize,
        needed: *mut usize,
    ) -> u32;
}

fn to_u32(s: &str) -> Vec<u32> {
    s.chars().map(|c| c as u32).collect()
}

fn from_u32(buf: &[u32]) -> String {
    buf.iter()
        .map(|&cp| char::from_u32(cp).expect("valid scalar value"))
        .collect()
}

fn load_host_ui31() -> Value {
    let raw = fs::read(HOST_UI31_PATH).expect("read host_ui31.json");
    serde_json::from_slice(&raw).expect("parse host_ui31.json")
}

struct EditorHandle {
    handle: u64,
    state: State,
}

impl Drop for EditorHandle {
    fn drop(&mut self) {
        if self.handle != 0 {
            let _ = narwhal_editor_close(self.handle);
        }
    }
}

impl EditorHandle {
    fn new(text: &[u32], multiline: bool, max_chars: Option<i64>) -> Self {
        let flags = u32::from(multiline) | (u32::from(max_chars.is_some()) << 1);
        let mut out = State::default();
        let rc = unsafe {
            narwhal_editor_edit(
                0,
                0,
                max_chars.unwrap_or(0),
                flags,
                text.as_ptr(),
                text.len(),
                &mut out,
                size_of::<State>(),
            )
        };
        assert_eq!(rc, 0, "editor construct failed: rc={rc}");
        Self {
            handle: out.handle,
            state: out,
        }
    }

    fn apply(&mut self, op: u32, value: i64, flags: u32, text: Option<&[u32]>) -> bool {
        let slice = text.unwrap_or(&[]);
        let mut out = State::default();
        let rc = unsafe {
            narwhal_editor_edit(
                self.handle,
                op,
                value,
                flags,
                slice.as_ptr(),
                slice.len(),
                &mut out,
                size_of::<State>(),
            )
        };
        assert_eq!(rc, 0, "editor op={op} failed: rc={rc}");
        self.state = out;
        out.flags & 4 != 0
    }

    fn read_u32(&self) -> Vec<u32> {
        let len = usize::try_from(self.state.length).expect("length fits usize");
        if len == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u32; len];
        let rc = unsafe {
            narwhal_editor_read(
                self.handle,
                self.state.text_revision,
                0,
                buf.as_mut_ptr(),
                len,
            )
        };
        assert_eq!(rc, 0, "editor read failed: rc={rc}");
        buf
    }

    fn read_text(&self) -> String {
        from_u32(&self.read_u32())
    }

    fn cut(&mut self) -> String {
        let text = self.read_text();
        let caret = usize::try_from(self.state.caret).expect("caret fits usize");
        let anchor = if self.state.anchor < 0 {
            None
        } else {
            Some(usize::try_from(self.state.anchor).expect("anchor fits usize"))
        };
        let chars: Vec<char> = text.chars().collect();
        let cut_text: String = match anchor {
            Some(a) if a != caret => chars[a.min(caret)..a.max(caret)].iter().collect(),
            _ => String::new(),
        };
        if !cut_text.is_empty() {
            self.apply(3, 0, 0, None);
        }
        cut_text
    }

    fn state_json(&self) -> Value {
        let anchor = if self.state.anchor < 0 {
            Value::Null
        } else {
            Value::from(self.state.anchor)
        };
        let max_chars = if self.state.flags & 2 != 0 {
            Value::from(self.state.max_chars)
        } else {
            Value::Null
        };
        serde_json::json!([
            self.read_text(),
            self.state.caret,
            anchor,
            self.state.flags & 1 != 0,
            max_chars,
        ])
    }
}

#[test]
fn editor_adapter_59_step_trace_from_host_ui31() {
    let data = load_host_ui31();
    let traces = data["editor_adapter"].as_array().expect("editor_adapter");
    assert_eq!(traces.len(), 1);
    let trace = &traces[0];
    let steps = trace["steps"].as_array().expect("steps");
    assert_eq!(steps.len(), 59);

    let args = trace["args"].as_array().expect("args");
    let text = to_u32(args[0].as_str().expect("text"));
    let multiline = args[1].as_bool().expect("multiline");
    let max_chars = args[2].as_i64();
    let mut ed = EditorHandle::new(&text, multiline, max_chars);
    assert_eq!(ed.state_json(), trace["initial"]);

    let mut seen_methods = std::collections::BTreeSet::new();
    for (idx, step) in steps.iter().enumerate() {
        let arr = step.as_array().expect("step array");
        let method = arr[0].as_str().expect("method");
        let margs = arr[1].as_array().expect("margs");
        seen_methods.insert(method.to_string());
        let outcome = match method {
            "insert" => {
                let cps = to_u32(margs[0].as_str().expect("insert text"));
                serde_json::json!(["ok", ed.apply(2, 0, 0, Some(&cps))])
            }
            "set_text" => {
                let cps = to_u32(margs[0].as_str().expect("set_text text"));
                ed.apply(1, 0, 0, Some(&cps));
                serde_json::json!(["ok", null])
            }
            "set_caret" => {
                let pos = margs[0].as_i64().expect("caret");
                let select = u32::from(margs[1].as_bool().expect("select"));
                ed.apply(5, pos, select, None);
                serde_json::json!(["ok", null])
            }
            "move" => {
                let delta = margs[0].as_i64().expect("delta");
                let select = u32::from(margs[1].as_bool().expect("select"));
                ed.apply(6, delta, select, None);
                serde_json::json!(["ok", null])
            }
            "home" => {
                let select = u32::from(margs[0].as_bool().expect("select"));
                ed.apply(7, 0, select, None);
                serde_json::json!(["ok", null])
            }
            "end" => {
                let select = u32::from(margs[0].as_bool().expect("select"));
                ed.apply(8, 0, select, None);
                serde_json::json!(["ok", null])
            }
            "select_all" => {
                ed.apply(9, 0, 0, None);
                serde_json::json!(["ok", null])
            }
            "backspace" => {
                ed.apply(3, 0, 0, None);
                serde_json::json!(["ok", null])
            }
            "delete" => {
                ed.apply(4, 0, 0, None);
                serde_json::json!(["ok", null])
            }
            "cut" => serde_json::json!(["ok", ed.cut()]),
            "_delete_selection" => serde_json::json!(["ok", ed.apply(16, 0, 0, None)]),
            other => panic!("unexpected method at step {idx}: {other}"),
        };
        assert_eq!(outcome, arr[2], "step {idx} ({method}) outcome mismatch");
        assert_eq!(
            ed.state_json(),
            arr[3],
            "step {idx} ({method}) state mismatch"
        );
    }
    let expected_methods: std::collections::BTreeSet<String> = [
        "insert",
        "cut",
        "move",
        "delete",
        "set_text",
        "home",
        "select_all",
        "set_caret",
        "backspace",
        "_delete_selection",
        "end",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(seen_methods, expected_methods);
}

#[test]
fn editor_raw_assignments_delta_and_movement_revision() {
    // Raw property assignments (ops 11..15), including raw NUL, CR, and lone surrogate code unit.
    let mut ed = EditorHandle::new(&to_u32("abc"), false, None);
    ed.apply(12, 1, 0, None); // caret = 1
    ed.apply(13, 2, 0, None); // anchor = 2
    let raw = [b'x' as u32, 0, b'\r' as u32, 0xD800];
    ed.apply(11, 0, 0, Some(&raw)); // raw text without normalization
    ed.apply(15, 2, 0, None); // max_chars = 2
    ed.apply(14, 1, 0, None); // multiline = true
    assert_eq!(ed.read_u32(), raw);
    assert_eq!(ed.state.caret, 1);
    assert_eq!(ed.state.anchor, 2);
    assert_eq!(ed.state.max_chars, 2);
    assert_eq!(ed.state.flags & 3, 3);
    ed.apply(13, 0, 1, None); // anchor = None
    assert_eq!(ed.state.anchor, -1);

    // Extreme movement clamping and 100k-char movement without text_revision bump.
    let big = vec![b'a' as u32; 100_000];
    let mut large = EditorHandle::new(&big, false, None);
    let rev0 = large.state.text_revision;
    for _ in 0..100 {
        large.apply(6, -1, 0, None);
        assert_eq!(large.state.text_revision, rev0);
    }
    assert_eq!(large.state.caret, 99_900);
    large.apply(6, i64::MAX / 2, 0, None);
    assert_eq!(large.state.caret, 100_000);
    large.apply(6, -(i64::MAX / 2), 0, None);
    assert_eq!(large.state.caret, 0);

    // Delta projection on insert, backspace, and SMP replacement.
    large.apply(8, 0, 0, None); // end
    large.apply(2, 0, 0, Some(&to_u32("Z")));
    assert_eq!(large.state.text_revision, rev0 + 1);
    assert_eq!(large.state.change_start, 100_000);
    assert_eq!(large.state.change_end, 100_000);
    assert_eq!(large.state.inserted, 1);

    large.apply(3, 0, 0, None); // backspace
    assert_eq!(large.state.change_start, 100_000);
    assert_eq!(large.state.change_end, 100_001);
    assert_eq!(large.state.inserted, 0);

    large.apply(5, 1, 0, None);
    large.apply(5, 5, 1, None);
    large.apply(2, 0, 0, Some(&to_u32("😀")));
    assert_eq!(large.state.change_start, 1);
    assert_eq!(large.state.change_end, 5);
    assert_eq!(large.state.inserted, 1);
    assert_eq!(large.state.length, 99_997);
}

#[test]
fn editor_abi_bounds_and_handle_lifetime() {
    assert_eq!(narwhal_editor_abi(), 1);
    assert_eq!(size_of::<State>(), 88);

    let mut ed = EditorHandle::new(&to_u32("abc"), false, None);
    let data = [88u32];
    let mut out = State::default();
    for bad_size in [0usize, size_of::<State>() - 1, size_of::<State>() + 1] {
        let rc = unsafe {
            narwhal_editor_edit(ed.handle, 2, 0, 0, data.as_ptr(), 1, &mut out, bad_size)
        };
        assert_eq!(rc, 1, "expected bad-size rc=1 for size={bad_size}");
    }
    let mut read_buf = [0u32; 2];
    for (start, count) in [(4usize, 0usize), (2, 2), (usize::MAX / 2, 0)] {
        let rc = unsafe {
            narwhal_editor_read(
                ed.handle,
                ed.state.text_revision,
                start,
                read_buf.as_mut_ptr(),
                count,
            )
        };
        assert_eq!(rc, 3, "expected bound rc=3 for start={start} count={count}");
    }
    assert_eq!(ed.read_text(), "abc");

    // Editor primitive ABI edit ("AV 😀" -> "AxyV 😀").
    let mut emo = EditorHandle::new(&to_u32("AV 😀"), false, None);
    emo.apply(5, 1, 0, None);
    emo.apply(2, 0, 0, Some(&to_u32("xy")));
    assert_eq!(emo.read_text(), "AxyV 😀");

    // Handle lifetime: close succeeds once, second close and subsequent edit return rc=2.
    let h = ed.handle;
    ed.handle = 0;
    assert_eq!(narwhal_editor_close(h), 0);
    assert_eq!(narwhal_editor_close(h), 2);
    let rc =
        unsafe { narwhal_editor_edit(h, 2, 0, 0, data.as_ptr(), 1, &mut out, size_of::<State>()) };
    assert_eq!(rc, 2);
}

#[derive(Default)]
struct MeasureState {
    texts: HashMap<(i64, u32), String>,
    log: Vec<(String, f64)>,
    fail_on: Option<String>,
    reenter_handle: Option<u64>,
    stateful_special: bool,
}

thread_local! {
    static MEASURE_STATE: RefCell<MeasureState> = RefCell::new(MeasureState::default());
}

unsafe extern "C" fn test_popup_measure(id: i64, kind: u32, size: f64, out: *mut f64) -> u32 {
    MEASURE_STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let text = st.texts.get(&(id, kind)).cloned().unwrap_or_default();
        if let Some(reenter) = st.reenter_handle {
            // Attempt re-entrant destroy while handle is checked out.
            let rc = unsafe { narwhal_popup_destroy(reenter) };
            assert_eq!(
                rc, 4,
                "re-entrant destroy during measure must return busy (4)"
            );
            return 1;
        }
        st.log.push((text.clone(), size));
        if st.fail_on.as_deref() == Some(text.as_str()) {
            return 1;
        }
        let width = if st.stateful_special {
            let base = match text.as_str() {
                "AV" => 201.0,
                "ffi" => 45.0,
                "e\u{0301}" => 17.0,
                _ => 0.0,
            };
            base + (st.log.len() as f64) * 0.75
        } else {
            (text.chars().count() as f64) * size * 0.6
        };
        unsafe {
            *out = width;
        }
        0
    })
}

fn apply_popup(
    handle: u64,
    req: &PopupRequest,
    key: &[u8],
    rows: &[PopupRow],
    use_measure: bool,
) -> (u32, PopupReply) {
    let mut reply = PopupReply::default();
    let rc = unsafe {
        narwhal_popup_apply(
            handle,
            req,
            size_of::<PopupRequest>(),
            if key.is_empty() {
                std::ptr::null()
            } else {
                key.as_ptr()
            },
            key.len(),
            if rows.is_empty() {
                std::ptr::null()
            } else {
                rows.as_ptr()
            },
            rows.len(),
            if use_measure {
                Some(test_popup_measure)
            } else {
                None
            },
            &mut reply,
            size_of::<PopupReply>(),
        )
    };
    (rc, reply)
}

fn read_guards(handle: u64, revision: u64) -> Vec<String> {
    let mut buf = [0u8; 4096];
    let mut needed = 0usize;
    let rc =
        unsafe { narwhal_popup_guards(handle, revision, buf.as_mut_ptr(), buf.len(), &mut needed) };
    assert_eq!(rc, 0);
    if needed == 0 {
        return Vec::new();
    }
    let s = std::str::from_utf8(&buf[..needed]).expect("utf8 guards");
    let mut out: Vec<String> = s
        .split('\0')
        .filter(|x| !x.is_empty())
        .map(String::from)
        .collect();
    out.sort();
    out
}

fn assert_approx(actual: f64, expected: f64, label: &str) {
    assert!(
        (actual - expected).abs() < 5e-8,
        "{label}: actual={actual} expected={expected}"
    );
}

#[test]
fn popup_abi_sizes_10k_traffic_and_fractional_gutters() {
    assert_eq!(unsafe { narwhal_popup_abi() }, 1);
    assert_eq!(size_of::<PopupRow>(), 24);
    assert_eq!(size_of::<PopupRequest>(), 64);
    assert_eq!(size_of::<PopupReply>(), 48);
    assert_eq!(size_of::<PopupPanelState>(), 192);

    // 10,000 root rows + 1 lazy child row; 100 MOUSEMOVE events keep layout_revision constant.
    MEASURE_STATE.with(|c| {
        let mut st = c.borrow_mut();
        *st = MeasureState::default();
        st.texts.insert((-1, 0), "Traffic".into());
        for i in 0..10_000i64 {
            st.texts.insert((i, 0), i.to_string());
        }
        st.texts.insert((10_000, 0), "lazy child".into());
    });
    let mut rows = vec![
        PopupRow {
            child_start: 0,
            child_count: 0,
            separator: 0,
        };
        10_001
    ];
    rows[9_999] = PopupRow {
        child_start: 10_000,
        child_count: 1,
        separator: 0,
    };
    let create_req = PopupRequest {
        op: 0,
        x: 1600.0,
        y: 1000.0,
        scale: 0.85,
        ..Default::default()
    };
    let (rc, r0) = apply_popup(0, &create_req, &[], &[], false);
    assert_eq!(rc, 0);
    let open_req = PopupRequest {
        op: 1,
        x: 120.0,
        y: 900.0,
        root_count: 10_000,
        title: 1,
        ..Default::default()
    };
    let (rc, r1) = apply_popup(r0.handle, &open_req, &[], &rows, true);
    assert_eq!(rc, 0);
    let mut panel = PopupPanelState::default();
    assert_eq!(
        unsafe {
            narwhal_popup_panel(
                r1.handle,
                r1.revision,
                0,
                &mut panel,
                size_of::<PopupPanelState>(),
            )
        },
        0
    );
    let mut rects = vec![[0.0f64; 4]; 1];
    assert_eq!(
        unsafe { narwhal_popup_rows(r1.handle, r1.revision, 0, 0, rects.as_mut_ptr(), 1) },
        0
    );
    let cx = (rects[0][0] + rects[0][2]) * 0.5;
    let cy = (rects[0][1] + rects[0][3]) * 0.5;
    let mut cur_rev = r1.revision;
    let layout_rev = r1.layout_revision;
    for _ in 0..100 {
        let ev = PopupRequest {
            op: 2,
            value: 0, // NOTHING
            x: cx,
            y: cy,
            ..Default::default()
        };
        let (rc, rr) = apply_popup(r1.handle, &ev, b"MOUSEMOVE", &[], true);
        assert_eq!(rc, 0);
        assert_eq!(rr.consumed, 1);
        assert_eq!(rr.layout_revision, layout_rev);
        cur_rev = rr.revision;
    }
    assert_eq!(
        unsafe {
            narwhal_popup_panel(
                r1.handle,
                cur_rev,
                0,
                &mut panel,
                size_of::<PopupPanelState>(),
            )
        },
        0
    );
    assert_eq!(panel.selected, 0);
    assert_eq!(unsafe { narwhal_popup_destroy(r1.handle) }, 0);

    // Fractional gutters at scale 0.85: no up/down gutters, max_scroll < 1e-6, rows inside body.
    MEASURE_STATE.with(|c| {
        let mut st = c.borrow_mut();
        *st = MeasureState::default();
        st.texts.insert((-1, 0), "Choose object".into());
        st.texts.insert((0, 0), "AV ffi".into());
        st.texts.insert((1, 0), "second".into());
    });
    let small_rows = [PopupRow::default(); 2];
    let (rc, r0) = apply_popup(0, &create_req, &[], &[], false);
    assert_eq!(rc, 0);
    let open_small = PopupRequest {
        op: 1,
        x: 352.0,
        y: 666.0,
        root_count: 2,
        title: 1,
        ..Default::default()
    };
    let (rc, r1) = apply_popup(r0.handle, &open_small, &[], &small_rows, true);
    assert_eq!(rc, 0);
    assert_eq!(
        unsafe {
            narwhal_popup_panel(
                r1.handle,
                r1.revision,
                0,
                &mut panel,
                size_of::<PopupPanelState>(),
            )
        },
        0
    );
    assert_eq!(panel.scrolling, 0);
    assert!(panel.max_scroll < 1e-6);
    let mut small_rects = [[0.0f64; 4]; 2];
    assert_eq!(
        unsafe { narwhal_popup_rows(r1.handle, r1.revision, 0, 0, small_rects.as_mut_ptr(), 2) },
        0
    );
    for r in small_rects {
        assert!(r[0] >= panel.body[0] - 1e-9 && r[2] <= panel.body[2] + 1e-9);
        assert!(r[1] >= panel.body[1] - 1e-9 && r[3] <= panel.body[3] + 1e-9);
    }
    assert_eq!(unsafe { narwhal_popup_destroy(r1.handle) }, 0);
}

#[test]
fn popup_metrics_lazy_nonadditive_stateful_from_host_ui31() {
    let data = load_host_ui31();
    let trace = &data["popup_metrics"];

    // Rows: [0: AV (shortcut ffi, child 3: e\u0301), 1: separator, 2: second, 3: e\u0301]
    MEASURE_STATE.with(|c| {
        let mut st = c.borrow_mut();
        *st = MeasureState {
            stateful_special: true,
            ..Default::default()
        };
        st.texts.insert((-1, 0), "Title".into());
        st.texts.insert((0, 0), "AV".into());
        st.texts.insert((0, 1), "ffi".into());
        st.texts.insert((2, 0), "second".into());
        st.texts.insert((3, 0), "e\u{0301}".into());
    });
    let rows = [
        PopupRow {
            child_start: 3,
            child_count: 1,
            separator: 0,
        },
        PopupRow {
            child_start: 0,
            child_count: 0,
            separator: 1,
        },
        PopupRow::default(),
        PopupRow::default(),
    ];

    let create_req = PopupRequest {
        op: 0,
        x: 1000.0,
        y: 800.0,
        scale: 0.85,
        ..Default::default()
    };
    let (rc, r0) = apply_popup(0, &create_req, &[], &[], false);
    assert_eq!(rc, 0);
    let open_req = PopupRequest {
        op: 1,
        x: 790.0,
        y: 650.0,
        root_count: 3,
        title: 1,
        ..Default::default()
    };
    let (rc, mut reply) = apply_popup(r0.handle, &open_req, &[], &rows, true);
    assert_eq!(rc, 0);

    let check_state = |reply: &PopupReply, expected: &Value, expected_calls: &Value| {
        assert_eq!(reply.panels > 0, expected["is_open"].as_bool().unwrap());
        let expected_releases: Vec<String> = expected["releases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(read_guards(reply.handle, reply.revision), expected_releases);
        let exp_panels = expected["panels"].as_array().unwrap();
        assert_eq!(reply.panels as usize, exp_panels.len());
        for (depth, ep) in exp_panels.iter().enumerate() {
            let mut p = PopupPanelState::default();
            assert_eq!(
                unsafe {
                    narwhal_popup_panel(
                        reply.handle,
                        reply.revision,
                        depth,
                        &mut p,
                        size_of::<PopupPanelState>(),
                    )
                },
                0
            );
            let exp_sel = ep["selected"].as_i64().unwrap_or(-1);
            assert_eq!(p.selected, exp_sel);
            assert_approx(p.offset, ep["offset"].as_f64().unwrap(), "offset");
            assert_approx(
                p.max_scroll,
                ep["max_scroll"].as_f64().unwrap(),
                "max_scroll",
            );
            assert_approx(p.width, ep["width"].as_f64().unwrap(), "width");
            for (i, v) in ep["rect"].as_array().unwrap().iter().enumerate() {
                assert_approx(p.rect[i], v.as_f64().unwrap(), "rect");
            }
            for (i, v) in ep["body"].as_array().unwrap().iter().enumerate() {
                assert_approx(p.body[i], v.as_f64().unwrap(), "body");
            }
            let exp_rects = ep["row_rects"].as_array().unwrap();
            let mut got_rects = vec![[0.0f64; 4]; exp_rects.len()];
            if !got_rects.is_empty() {
                assert_eq!(
                    unsafe {
                        narwhal_popup_rows(
                            reply.handle,
                            reply.revision,
                            depth,
                            0,
                            got_rects.as_mut_ptr(),
                            got_rects.len(),
                        )
                    },
                    0
                );
            }
            for (got, want) in got_rects.iter().zip(exp_rects.iter()) {
                for (i, v) in want.as_array().unwrap().iter().enumerate() {
                    assert_approx(got[i], v.as_f64().unwrap(), "row_rect");
                }
            }
        }
        MEASURE_STATE.with(|c| {
            let st = c.borrow();
            let got_calls: Vec<Value> = st
                .log
                .iter()
                .map(|(t, s)| serde_json::json!([t, s]))
                .collect();
            assert_eq!(Value::Array(got_calls), *expected_calls);
        });
    };

    check_state(&reply, &trace["initial"], &trace["calls"]);
    MEASURE_STATE.with(|c| {
        assert!(!c.borrow().log.iter().any(|(t, _)| t == "e\u{0301}"));
    });

    for step in trace["steps"].as_array().unwrap() {
        let key = step["key"].as_str().unwrap();
        let ev = PopupRequest {
            op: 2,
            value: 1, // PRESS
            ..Default::default()
        };
        let (rc, next) = apply_popup(reply.handle, &ev, key.as_bytes(), &[], true);
        assert_eq!(rc, 0);
        reply = next;
        check_state(&reply, &step["state"], &step["calls"]);
    }
    MEASURE_STATE.with(|c| {
        let count = c
            .borrow()
            .log
            .iter()
            .filter(|(t, _)| t == "e\u{0301}")
            .count();
        assert_eq!(count, 2);
    });
    assert_eq!(unsafe { narwhal_popup_destroy(reply.handle) }, 0);
}

#[test]
fn popup_failure_reopen_reentrancy_stale_and_guard_transfer() {
    // 1. Lazy submenu measurement failure returns rc=5 and does not replay.
    MEASURE_STATE.with(|c| {
        let mut st = c.borrow_mut();
        *st = MeasureState {
            fail_on: Some("explode".into()),
            ..Default::default()
        };
        st.texts.insert((-1, 0), "Choose object".into());
        st.texts.insert((0, 0), "parent".into());
        st.texts.insert((1, 0), "explode".into());
    });
    let rows = [
        PopupRow {
            child_start: 1,
            child_count: 1,
            separator: 0,
        },
        PopupRow::default(),
    ];
    let create_req = PopupRequest {
        op: 0,
        x: 1600.0,
        y: 1000.0,
        scale: 0.85,
        ..Default::default()
    };
    let (rc, r0) = apply_popup(0, &create_req, &[], &[], false);
    assert_eq!(rc, 0);
    let open_req = PopupRequest {
        op: 1,
        x: 352.0,
        y: 666.0,
        root_count: 1,
        title: 1,
        ..Default::default()
    };
    let (rc, r1) = apply_popup(r0.handle, &open_req, &[], &rows, true);
    assert_eq!(rc, 0);
    let press = PopupRequest {
        op: 2,
        value: 1,
        ..Default::default()
    };
    let (rc, r2) = apply_popup(r1.handle, &press, b"HOME", &[], true);
    assert_eq!(rc, 0);
    let (rc, _r3) = apply_popup(r2.handle, &press, b"RIGHT_ARROW", &[], true);
    assert_eq!(rc, 5, "measurement callback failure must return rc=5");
    assert_eq!(unsafe { narwhal_popup_destroy(r1.handle) }, 0);

    // 2. Stale revision panel read -> rc=2; post-destroy panel read -> rc=2; monotonic handles.
    MEASURE_STATE.with(|c| {
        let mut st = c.borrow_mut();
        *st = MeasureState::default();
        st.texts.insert((0, 0), "leaf".into());
    });
    let leaf = [PopupRow::default()];
    let (rc, a0) = apply_popup(0, &create_req, &[], &[], false);
    assert_eq!(rc, 0);
    assert!(a0.handle > r1.handle);
    let (rc, a1) = apply_popup(
        a0.handle,
        &PopupRequest {
            op: 1,
            x: 100.0,
            y: 500.0,
            root_count: 1,
            ..Default::default()
        },
        &[],
        &leaf,
        true,
    );
    assert_eq!(rc, 0);
    let (rc, a2) = apply_popup(a1.handle, &press, b"HOME", &[], true);
    assert_eq!(rc, 0);
    let mut panel = PopupPanelState::default();
    assert_eq!(
        unsafe {
            narwhal_popup_panel(
                a1.handle,
                a1.revision,
                0,
                &mut panel,
                size_of::<PopupPanelState>(),
            )
        },
        2
    );

    // 3. Re-entrancy during measurement returns rc=4 on inner destroy and rc=5 on outer open.
    MEASURE_STATE.with(|c| {
        let mut st = c.borrow_mut();
        st.reenter_handle = Some(a1.handle);
    });
    let (rc, _) = apply_popup(
        a1.handle,
        &PopupRequest {
            op: 1,
            x: 0.0,
            y: 0.0,
            root_count: 1,
            title: 1,
            ..Default::default()
        },
        &[],
        &leaf,
        true,
    );
    assert_eq!(rc, 5);
    MEASURE_STATE.with(|c| c.borrow_mut().reenter_handle = None);

    // 4. Same-window guard transfer (op 7) preserves pending release guard across owners.
    let (rc, b0) = apply_popup(0, &create_req, &[], &[], false);
    assert_eq!(rc, 0);
    let (rc, b1) = apply_popup(
        b0.handle,
        &PopupRequest {
            op: 1,
            root_count: 1,
            ..Default::default()
        },
        &[],
        &leaf,
        true,
    );
    assert_eq!(rc, 0);
    let (rc, _) = apply_popup(b1.handle, &press, b"BUTTON7MOUSE", &[], true);
    assert_eq!(rc, 0);
    let (rc, c0) = apply_popup(0, &create_req, &[], &[], false);
    assert_eq!(rc, 0);
    let (rc, c1) = apply_popup(
        c0.handle,
        &PopupRequest {
            op: 7,
            source: b1.handle,
            ..Default::default()
        },
        &[],
        &[],
        false,
    );
    assert_eq!(rc, 0);
    let (rc, c2) = apply_popup(
        c1.handle,
        &PopupRequest {
            op: 2,
            value: 2, // RELEASE
            ..Default::default()
        },
        b"BUTTON7MOUSE",
        &[],
        true,
    );
    assert_eq!(rc, 0);
    assert_eq!(
        c2.consumed, 1,
        "transferred release guard must consume RELEASE"
    );

    assert_eq!(unsafe { narwhal_popup_destroy(a2.handle) }, 0);
    assert_eq!(
        unsafe {
            narwhal_popup_panel(
                a2.handle,
                a2.revision,
                0,
                &mut panel,
                size_of::<PopupPanelState>(),
            )
        },
        2
    );
    assert_eq!(unsafe { narwhal_popup_destroy(b1.handle) }, 0);
    assert_eq!(unsafe { narwhal_popup_destroy(c2.handle) }, 0);
}

#[test]
fn header_c11_layout_and_prototypes() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let compiler = ["cc", "gcc", "clang"].into_iter().find(|c| {
        Command::new(c)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    });
    let Some(cc) = compiler else {
        #[cfg(unix)]
        panic!("ABI header check requires a C compiler on Unix");
        #[cfg(not(unix))]
        return;
    };
    let source = r#"#include "narwhal_ui_core.h"
_Static_assert(sizeof(NarwhalEditorState) == 88, "editor ABI changed");
_Static_assert(sizeof(NarwhalPopupRow) == 24, "row layout");
_Static_assert(sizeof(NarwhalPopupRequest) == 64, "request layout");
_Static_assert(sizeof(NarwhalPopupReply) == 48, "reply layout");
_Static_assert(sizeof(NarwhalPopupPanel) == 192, "panel layout");
uint32_t probe(uint64_t h, NarwhalPopupRequest *r, NarwhalPopupRow *rows,
               NarwhalPopupMeasure m, NarwhalPopupReply *out) {
    return narwhal_popup_apply(h, r, sizeof(*r), 0, 0, rows, 1, m, out, sizeof(*out));
}
"#;
    let mut child = Command::new(cc)
        .args([
            "-std=c11",
            "-Werror",
            "-Wcomment",
            "-fsyntax-only",
            "-I",
            env!("CARGO_MANIFEST_DIR"),
            "-x",
            "c",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn C compiler");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(source.as_bytes())
        .expect("write C probe");
    let out = child.wait_with_output().expect("wait C compiler");
    assert!(
        out.status.success(),
        "C11 header check failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
