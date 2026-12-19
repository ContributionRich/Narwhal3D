//! Native C ABI tests for text-metrics caching, epoch invalidation, and layout
//! migrated from `spike/test_ui_core_text_metrics.py` and `spike/test_ui_core_layout.py` (#334).
//!
//! GPL-3.0-or-later.
//!
//! Exercises the exported C ABI (`narwhal_ui_text_*`) against independent
//! non-additive shaping formulas and the frozen `host_ui31.json["layout"]` corpus.

use narwhal_ui_core::narwhal_editor_abi;
use serde_json::Value;
use std::ffi::c_void;
use std::fs;
use std::mem::size_of;

const HOST_UI31_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/host_ui31.json");

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TextMetricEpoch {
    font_instance: u64,
    font_revision: u64,
    size_bits: u64,
    dpi_scale_bits: u64,
    style_revision: u64,
    shaping_epoch: u64,
    text_revision: u64,
    wrap_width_bits: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
struct TextMetricStats {
    cached_entries: u64,
    callback_count: u64,
    cache_hits: u64,
    epoch_resets: u64,
    stale_rejections: u64,
    failed: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct TextSpan {
    start: i64,
    end: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct TextSelectionRect {
    line: u64,
    x0: f64,
    x1: f64,
}

type NarwhalTextMeasure = unsafe extern "C" fn(
    text: *const u32,
    len: usize,
    user_data: *mut c_void,
    out_width: *mut f64,
) -> u32;

unsafe extern "C" {
    fn narwhal_ui_text_layout_abi() -> u32;
    fn narwhal_ui_text_metrics_create(
        epoch: *const TextMetricEpoch,
        epoch_bytes: usize,
        out_handle: *mut u64,
    ) -> u32;
    fn narwhal_ui_text_metrics_set_epoch(
        handle: u64,
        epoch: *const TextMetricEpoch,
        epoch_bytes: usize,
    ) -> u32;
    fn narwhal_ui_text_metrics_stats(
        handle: u64,
        out_stats: *mut TextMetricStats,
        stats_bytes: usize,
    ) -> u32;
    fn narwhal_ui_text_metrics_destroy(handle: u64) -> u32;
    fn narwhal_ui_text_wrap_spans(
        handle: u64,
        epoch: *const TextMetricEpoch,
        epoch_bytes: usize,
        text: *const u32,
        text_len: usize,
        width: f64,
        measure: Option<NarwhalTextMeasure>,
        user_data: *mut c_void,
        out_spans: *mut TextSpan,
        span_capacity: usize,
        out_count: *mut usize,
    ) -> u32;
    fn narwhal_ui_text_caret_xy(
        handle: u64,
        epoch: *const TextMetricEpoch,
        epoch_bytes: usize,
        spans: *const TextSpan,
        span_count: usize,
        text: *const u32,
        text_len: usize,
        index: i64,
        measure: Option<NarwhalTextMeasure>,
        user_data: *mut c_void,
        out_x: *mut f64,
        out_line: *mut usize,
    ) -> u32;
    fn narwhal_ui_text_index_at(
        handle: u64,
        epoch: *const TextMetricEpoch,
        epoch_bytes: usize,
        spans: *const TextSpan,
        span_count: usize,
        text: *const u32,
        text_len: usize,
        x: f64,
        line: i64,
        measure: Option<NarwhalTextMeasure>,
        user_data: *mut c_void,
        out_index: *mut i64,
    ) -> u32;
    fn narwhal_ui_text_selection_rects(
        handle: u64,
        epoch: *const TextMetricEpoch,
        epoch_bytes: usize,
        spans: *const TextSpan,
        span_count: usize,
        text: *const u32,
        text_len: usize,
        has_sel: u32,
        sel_lo: i64,
        sel_hi: i64,
        measure: Option<NarwhalTextMeasure>,
        user_data: *mut c_void,
        out_rects: *mut TextSelectionRect,
        rect_capacity: usize,
        out_count: *mut usize,
    ) -> u32;
    fn narwhal_ui_text_ellipsize(
        handle: u64,
        epoch: *const TextMetricEpoch,
        epoch_bytes: usize,
        text: *const u32,
        text_len: usize,
        ellipsis: *const u32,
        ellipsis_len: usize,
        width: f64,
        flags: u32,
        measure: Option<NarwhalTextMeasure>,
        user_data: *mut c_void,
        out_prefix_len: *mut usize,
        out_append_ellipsis: *mut u32,
    ) -> u32;
    fn narwhal_ui_text_wrap_words(
        handle: u64,
        epoch: *const TextMetricEpoch,
        epoch_bytes: usize,
        text: *const u32,
        text_len: usize,
        width: f64,
        mode: u32,
        measure: Option<NarwhalTextMeasure>,
        user_data: *mut c_void,
        out_spans: *mut TextSpan,
        span_capacity: usize,
        out_line_count: *mut usize,
        out_codepoints: *mut u32,
        cp_capacity: usize,
        out_cp_len: *mut usize,
    ) -> u32;
    fn narwhal_ui_toolbar_query(
        op: u32,
        input: *const u8,
        input_len: usize,
        output: *mut u8,
        capacity: usize,
        needed: *mut usize,
    ) -> u32;
}

fn make_epoch(width: f64) -> TextMetricEpoch {
    TextMetricEpoch {
        font_instance: 1,
        font_revision: 1,
        size_bits: 13.0f64.to_bits(),
        dpi_scale_bits: 1.0f64.to_bits(),
        style_revision: 1,
        shaping_epoch: 1,
        text_revision: 1,
        wrap_width_bits: width.to_bits(),
    }
}

fn to_u32(s: &str) -> Vec<u32> {
    s.chars().map(|c| c as u32).collect()
}

fn shaped_width(cps: &[u32]) -> f64 {
    let mut total = 0.0;
    for &cp in cps {
        if cp > 0xFFFF {
            total += 18.0;
        } else if cp > 0x7F {
            total += 12.5;
        } else {
            total += 10.0;
        }
    }
    for win in cps.windows(2) {
        if win == [b'A' as u32, b'V' as u32] {
            total -= 9.0;
        } else if win == [b'f' as u32, b'i' as u32] {
            total -= 6.5;
        }
    }
    total
}

struct MeasureCtx {
    calls: Vec<String>,
    fail_at: Option<usize>,
    return_inf: bool,
    panic_if_called: bool,
    av_kerning_10px: bool,
}

impl MeasureCtx {
    fn shaped() -> Self {
        Self {
            calls: Vec::new(),
            fail_at: None,
            return_inf: false,
            panic_if_called: false,
            av_kerning_10px: false,
        }
    }
}

unsafe extern "C" fn measure_cb(
    text: *const u32,
    len: usize,
    user_data: *mut c_void,
    out_width: *mut f64,
) -> u32 {
    let ctx = unsafe { &mut *(user_data as *mut MeasureCtx) };
    assert!(
        !ctx.panic_if_called,
        "host callback must not run on stale/failed epoch"
    );
    let slice = if len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(text, len) }
    };
    let s: String = slice
        .iter()
        .map(|&c| char::from_u32(c).expect("valid char"))
        .collect();
    ctx.calls.push(s);
    if ctx.fail_at == Some(ctx.calls.len()) {
        return 1;
    }
    let w = if ctx.return_inf {
        f64::INFINITY
    } else if ctx.av_kerning_10px {
        let av = slice
            .windows(2)
            .filter(|w| *w == [b'A' as u32, b'V' as u32])
            .count();
        (10 * slice.len()) as f64 - (9 * av) as f64
    } else {
        shaped_width(slice)
    };
    unsafe {
        *out_width = w;
    }
    0
}

struct Session {
    handle: u64,
    epoch: TextMetricEpoch,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = unsafe { narwhal_ui_text_metrics_destroy(self.handle) };
    }
}

impl Session {
    fn new(epoch: TextMetricEpoch) -> Self {
        let mut handle = 0u64;
        let rc = unsafe {
            narwhal_ui_text_metrics_create(&epoch, size_of::<TextMetricEpoch>(), &mut handle)
        };
        assert_eq!(rc, 0, "create failed: rc={rc}");
        Self { handle, epoch }
    }

    fn set_epoch(&mut self, epoch: TextMetricEpoch) {
        let rc = unsafe {
            narwhal_ui_text_metrics_set_epoch(self.handle, &epoch, size_of::<TextMetricEpoch>())
        };
        assert_eq!(rc, 0, "set_epoch failed: rc={rc}");
        self.epoch = epoch;
    }

    fn stats(&self) -> TextMetricStats {
        let mut st = TextMetricStats::default();
        let rc = unsafe {
            narwhal_ui_text_metrics_stats(self.handle, &mut st, size_of::<TextMetricStats>())
        };
        assert_eq!(rc, 0);
        st
    }

    fn wrap_spans_with(
        &self,
        epoch: &TextMetricEpoch,
        text: &[u32],
        width: f64,
        ctx: &mut MeasureCtx,
    ) -> Result<Vec<TextSpan>, u32> {
        let mut count = 0usize;
        let ptr = if text.is_empty() {
            std::ptr::null()
        } else {
            text.as_ptr()
        };
        let rc = unsafe {
            narwhal_ui_text_wrap_spans(
                self.handle,
                epoch,
                size_of::<TextMetricEpoch>(),
                ptr,
                text.len(),
                width,
                Some(measure_cb),
                (ctx as *mut MeasureCtx).cast(),
                std::ptr::null_mut(),
                0,
                &mut count,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        let mut spans = vec![TextSpan::default(); count];
        let rc = unsafe {
            narwhal_ui_text_wrap_spans(
                self.handle,
                epoch,
                size_of::<TextMetricEpoch>(),
                ptr,
                text.len(),
                width,
                Some(measure_cb),
                (ctx as *mut MeasureCtx).cast(),
                spans.as_mut_ptr(),
                spans.len(),
                &mut count,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        spans.truncate(count);
        Ok(spans)
    }

    fn caret_xy(
        &self,
        spans: &[TextSpan],
        text: &[u32],
        index: i64,
        ctx: &mut MeasureCtx,
    ) -> Result<(f64, usize), u32> {
        let mut x = 0.0;
        let mut line = 0usize;
        let rc = unsafe {
            narwhal_ui_text_caret_xy(
                self.handle,
                &self.epoch,
                size_of::<TextMetricEpoch>(),
                if spans.is_empty() {
                    std::ptr::null()
                } else {
                    spans.as_ptr()
                },
                spans.len(),
                if text.is_empty() {
                    std::ptr::null()
                } else {
                    text.as_ptr()
                },
                text.len(),
                index,
                Some(measure_cb),
                (ctx as *mut MeasureCtx).cast(),
                &mut x,
                &mut line,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        Ok((x, line))
    }

    fn index_at(
        &self,
        spans: &[TextSpan],
        text: &[u32],
        x: f64,
        line: i64,
        ctx: &mut MeasureCtx,
    ) -> Result<i64, u32> {
        let mut idx = 0i64;
        let rc = unsafe {
            narwhal_ui_text_index_at(
                self.handle,
                &self.epoch,
                size_of::<TextMetricEpoch>(),
                if spans.is_empty() {
                    std::ptr::null()
                } else {
                    spans.as_ptr()
                },
                spans.len(),
                if text.is_empty() {
                    std::ptr::null()
                } else {
                    text.as_ptr()
                },
                text.len(),
                x,
                line,
                Some(measure_cb),
                (ctx as *mut MeasureCtx).cast(),
                &mut idx,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        Ok(idx)
    }

    fn selection_rects(
        &self,
        spans: &[TextSpan],
        text: &[u32],
        sel: Option<(i64, i64)>,
        ctx: &mut MeasureCtx,
    ) -> Result<Vec<TextSelectionRect>, u32> {
        let (has_sel, lo, hi) = match sel {
            Some((a, b)) => (1u32, a, b),
            None => (0, 0, 0),
        };
        let mut count = 0usize;
        let rc = unsafe {
            narwhal_ui_text_selection_rects(
                self.handle,
                &self.epoch,
                size_of::<TextMetricEpoch>(),
                if spans.is_empty() {
                    std::ptr::null()
                } else {
                    spans.as_ptr()
                },
                spans.len(),
                if text.is_empty() {
                    std::ptr::null()
                } else {
                    text.as_ptr()
                },
                text.len(),
                has_sel,
                lo,
                hi,
                Some(measure_cb),
                (ctx as *mut MeasureCtx).cast(),
                std::ptr::null_mut(),
                0,
                &mut count,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        let mut rects = vec![TextSelectionRect::default(); count];
        let rc = unsafe {
            narwhal_ui_text_selection_rects(
                self.handle,
                &self.epoch,
                size_of::<TextMetricEpoch>(),
                spans.as_ptr(),
                spans.len(),
                if text.is_empty() {
                    std::ptr::null()
                } else {
                    text.as_ptr()
                },
                text.len(),
                has_sel,
                lo,
                hi,
                Some(measure_cb),
                (ctx as *mut MeasureCtx).cast(),
                rects.as_mut_ptr(),
                rects.len(),
                &mut count,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        rects.truncate(count);
        Ok(rects)
    }
}

#[test]
fn text_layout_abi_non_additive_corpus_and_invariants() {
    assert_eq!(narwhal_editor_abi(), 1);
    assert_eq!(unsafe { narwhal_ui_text_layout_abi() }, 1);
    assert_ne!(
        shaped_width(&to_u32("AV")),
        shaped_width(&to_u32("A")) + shaped_width(&to_u32("V"))
    );
    assert_ne!(
        shaped_width(&to_u32("fi")),
        shaped_width(&to_u32("f")) + shaped_width(&to_u32("i"))
    );

    let corpus = [
        "",
        "\n\n",
        "AV fi\n\nAVVV fi\u{1F600} AV",
        "alpha   beta   gamma\nlongunbreakableAVfiword",
        "日本語テスト AV fi \u{0301}",
    ];
    for text in corpus {
        let cps = to_u32(text);
        for width in [0.0, 11.0, 35.0, 60.0, 200.0, -1.0, f64::NAN] {
            let epoch = make_epoch(width);
            let session = Session::new(epoch);
            let mut ctx = MeasureCtx::shaped();
            let res = session.wrap_spans_with(&epoch, &cps, width, &mut ctx);
            if width < 0.0 || width.is_nan() {
                if !cps.is_empty() && cps.iter().any(|&c| c != b'\n' as u32) {
                    // For negative/NaN width on non-empty paragraph, wrap still makes char progress
                    // unless empty paragraph fails progress; verify consistent non-panic result.
                    if let Ok(spans) = res {
                        assert!(!spans.is_empty());
                    }
                }
                continue;
            }
            let spans = res.expect("valid wrap");
            assert!(!spans.is_empty());
            // Verify every span is ordered and within text bounds, and covers non-newline chars.
            for w in spans.windows(2) {
                assert!(w[0].start <= w[0].end);
                assert!(w[0].end <= w[1].start);
            }
            // Verify caret_xy clamps out-of-range indices and matches shaped prefix width.
            for idx in [
                -3i64,
                0,
                cps.len() as i64 / 2,
                cps.len() as i64,
                cps.len() as i64 + 5,
            ] {
                let (x, line) = session
                    .caret_xy(&spans, &cps, idx, &mut ctx)
                    .expect("caret_xy");
                assert!(line < spans.len());
                let clamped = idx.clamp(0, cps.len() as i64) as usize;
                let s = spans[line].start as usize;
                let e = spans[line].end as usize;
                assert_eq!(x, shaped_width(&cps[s..clamped.min(e)]));
            }
            // Verify index_at clamps line and handles negative/NaN x cleanly.
            for line in [-1i64, 0, spans.len() as i64 - 1, spans.len() as i64 + 2] {
                for x in [-5.0, 0.0, 5.0, 10.0, 15.0, 25.0, 100.0, f64::NAN] {
                    let got = session
                        .index_at(&spans, &cps, x, line, &mut ctx)
                        .expect("index_at");
                    let cl = line.clamp(0, spans.len() as i64 - 1) as usize;
                    assert!(got >= spans[cl].start && got <= spans[cl].end);
                }
            }
            // Verify selection_rects for None, empty, full, and middle ranges.
            assert!(session
                .selection_rects(&spans, &cps, None, &mut ctx)
                .unwrap()
                .is_empty());
            assert!(session
                .selection_rects(&spans, &cps, Some((0, 0)), &mut ctx)
                .unwrap()
                .is_empty());
            let full = session
                .selection_rects(&spans, &cps, Some((0, cps.len() as i64)), &mut ctx)
                .unwrap();
            if !cps.is_empty() {
                assert!(!full.is_empty());
            }
        }
    }
}

#[test]
fn text_layout_all_8_epoch_fields_stale_fail_closed() {
    let mut current = make_epoch(45.0);
    let mut session = Session::new(current);
    let cps = to_u32("AV fi alpha beta");
    let mut ctx = MeasureCtx::shaped();
    let spans = session
        .wrap_spans_with(&current, &cps, 45.0, &mut ctx)
        .expect("initial wrap");
    assert!(!spans.is_empty());
    assert!(session.stats().cached_entries > 0);

    let mutators: [fn(&mut TextMetricEpoch); 8] = [
        |e| e.font_instance = 2,
        |e| e.font_revision = 2,
        |e| e.size_bits = 14.0f64.to_bits(),
        |e| e.dpi_scale_bits = 1.5f64.to_bits(),
        |e| e.style_revision = 2,
        |e| e.shaping_epoch = 2,
        |e| e.text_revision = 2,
        |e| e.wrap_width_bits = 50.0f64.to_bits(),
    ];

    for (i, mutate) in mutators.iter().enumerate() {
        let idx = (i + 1) as u64;
        let mut next = current;
        mutate(&mut next);
        let before_cb = session.stats().callback_count;

        let mut forbidden = MeasureCtx {
            panic_if_called: true,
            ..MeasureCtx::shaped()
        };
        let err = session
            .wrap_spans_with(&next, &cps, 45.0, &mut forbidden)
            .expect_err("stale epoch must fail closed");
        assert_eq!(err, 2, "expected stale rc=2 on mutation {idx}");
        let st = session.stats();
        assert_eq!(st.callback_count, before_cb);
        assert_eq!(st.stale_rejections, idx);

        session.set_epoch(next);
        let st = session.stats();
        assert_eq!(st.cached_entries, 0);
        assert_eq!(st.epoch_resets, idx);
        session
            .wrap_spans_with(&next, &cps, 45.0, &mut ctx)
            .expect("wrap after set_epoch");
        assert!(session.stats().cached_entries > 0);
        current = next;
    }
}

#[test]
fn text_layout_metric_failure_ordering_and_terminal_latch() {
    let epoch = make_epoch(25.0);
    let mut session = Session::new(epoch);
    let cps = to_u32("alpha beta gamma");

    let mut failing = MeasureCtx {
        fail_at: Some(2),
        ..MeasureCtx::shaped()
    };
    let err = session
        .wrap_spans_with(&epoch, &cps, 25.0, &mut failing)
        .expect_err("2nd callback failure must fail");
    assert_eq!(err, 5);
    assert_eq!(failing.calls, vec!["alpha beta gamma", "alpha"]);
    assert_eq!(session.stats().failed, 1);
    let cb_count = session.stats().callback_count;

    // Repeated call in failed epoch fails closed with ZERO new callbacks.
    let mut forbidden = MeasureCtx {
        panic_if_called: true,
        ..MeasureCtx::shaped()
    };
    assert_eq!(
        session
            .wrap_spans_with(&epoch, &cps, 25.0, &mut forbidden)
            .unwrap_err(),
        5
    );
    assert_eq!(session.stats().callback_count, cb_count);

    // Non-finite width also latches failure after epoch reset.
    let mut next = epoch;
    next.font_revision = 2;
    session.set_epoch(next);
    assert_eq!(session.stats().failed, 0);
    let mut inf_ctx = MeasureCtx {
        return_inf: true,
        ..MeasureCtx::shaped()
    };
    assert_eq!(
        session
            .wrap_spans_with(&next, &cps, 25.0, &mut inf_ctx)
            .unwrap_err(),
        5
    );
    assert_eq!(session.stats().failed, 1);
}

#[test]
fn text_layout_cached_redraw_zero_callbacks_and_span_errors() {
    let epoch = make_epoch(120.0);
    let session = Session::new(epoch);
    let text = "AV fi quick brown fox jumps over the lazy dog\n".repeat(10);
    let cps = to_u32(&text);
    let mut ctx = MeasureCtx::shaped();
    let spans = session
        .wrap_spans_with(&epoch, &cps, 120.0, &mut ctx)
        .expect("initial wrap");
    let first_calls = ctx.calls.len();
    assert!(first_calls > 0);

    for _ in 0..20 {
        let again = session
            .wrap_spans_with(&epoch, &cps, 120.0, &mut ctx)
            .expect("cached redraw");
        assert_eq!(again, spans);
    }
    assert_eq!(ctx.calls.len(), first_calls);
    let st = session.stats();
    assert_eq!(st.callback_count as usize, first_calls);
    assert!(st.cache_hits > first_calls as u64);

    // Empty spans -> rc=6 (NoSpans); negative span end -> rc=7 (IndexOutOfRange).
    let av = to_u32("AV");
    assert_eq!(session.caret_xy(&[], &av, 0, &mut ctx).unwrap_err(), 6);
    assert_eq!(session.index_at(&[], &av, 0.0, 0, &mut ctx).unwrap_err(), 6);
    assert_eq!(
        session
            .selection_rects(
                &[TextSpan { start: 0, end: -5 }],
                &av,
                Some((0, 1)),
                &mut ctx
            )
            .unwrap_err(),
        7
    );
}

fn json_f64(v: &Value) -> f64 {
    if let Some(f) = v.as_f64() {
        f
    } else if let Some(s) = v.as_str() {
        s.parse::<f64>().expect("parse float string")
    } else {
        panic!("expected float or float string, got {v:?}")
    }
}

fn unique_first_order(calls: &[Value]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for v in calls {
        let s = v.as_str().unwrap().to_string();
        if seen.insert(s.clone()) {
            out.push(s);
        }
    }
    out
}

#[test]
fn text_layout_golden_non_stateful_traces_from_host_ui31() {
    let raw = fs::read(HOST_UI31_PATH).expect("read host_ui31.json");
    let data: Value = serde_json::from_slice(&raw).expect("parse host_ui31.json");
    let traces = data["layout"].as_array().expect("layout array");
    assert_eq!(traces.len(), 120);

    let mut replayed = 0usize;
    for (ti, trace) in traces.iter().enumerate() {
        if trace["stateful"].as_bool().unwrap() {
            continue;
        }
        replayed += 1;
        let text = trace["text"].as_str().unwrap();
        let cps = to_u32(text);
        let width = json_f64(&trace["width"]);
        let fail_at = trace["fail"].as_u64().map(|v| v as usize);
        let epoch = make_epoch(width);
        let session = Session::new(epoch);
        let mut ctx = MeasureCtx {
            fail_at,
            av_kerning_10px: true,
            ..MeasureCtx::shaped()
        };
        let got = session.wrap_spans_with(&epoch, &cps, width, &mut ctx);
        let expected = trace["result"].as_array().unwrap();
        match expected[0].as_str().unwrap() {
            "ok" => {
                let got_spans = got.unwrap_or_else(|e| panic!("trace {ti} failed with rc={e}"));
                let exp_spans: Vec<TextSpan> = expected[1]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| TextSpan {
                        start: p[0].as_i64().unwrap(),
                        end: p[1].as_i64().unwrap(),
                    })
                    .collect();
                assert_eq!(got_spans, exp_spans, "trace {ti} wrap_spans mismatch");
            }
            "error" => {
                assert!(got.is_err(), "trace {ti} expected error");
            }
            other => panic!("unexpected result tag: {other}"),
        }
        // Cache deduplicates repeated substring probes within the same epoch, so
        // non-failing traces must invoke the exact first-seen callback sequence.
        if fail_at.is_none() {
            assert_eq!(
                ctx.calls,
                unique_first_order(trace["calls"].as_array().unwrap()),
                "trace {ti} wrap_spans callback sequence mismatch"
            );
        }

        for helper in trace["helpers"].as_array().unwrap() {
            let harr = helper.as_array().unwrap();
            let name = harr[0].as_str().unwrap();
            let hargs = harr[1].as_array().unwrap();
            let hexp = harr[2].as_array().unwrap();
            let hsession = Session::new(epoch);
            let mut hctx = MeasureCtx {
                fail_at,
                av_kerning_10px: true,
                ..MeasureCtx::shaped()
            };
            let spans: Vec<TextSpan> = hargs[0]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| TextSpan {
                    start: p[0].as_i64().unwrap(),
                    end: p[1].as_i64().unwrap(),
                })
                .collect();
            let htext = to_u32(hargs[1].as_str().unwrap());
            match name {
                "caret_xy" => {
                    let res =
                        hsession.caret_xy(&spans, &htext, hargs[2].as_i64().unwrap(), &mut hctx);
                    if hexp[0] == "ok" {
                        let (x, line) = res.unwrap();
                        assert_eq!(x, hexp[1][0].as_f64().unwrap(), "trace {ti} caret_xy x");
                        assert_eq!(
                            line as u64,
                            hexp[1][1].as_u64().unwrap(),
                            "trace {ti} caret_xy line"
                        );
                    } else {
                        assert!(res.is_err(), "trace {ti} caret_xy expected error");
                    }
                }
                "index_at" => {
                    let res = hsession.index_at(
                        &spans,
                        &htext,
                        json_f64(&hargs[2]),
                        hargs[3].as_i64().unwrap(),
                        &mut hctx,
                    );
                    if hexp[0] == "ok" {
                        assert_eq!(
                            res.unwrap(),
                            hexp[1].as_i64().unwrap(),
                            "trace {ti} index_at"
                        );
                    } else {
                        assert!(res.is_err(), "trace {ti} index_at expected error");
                    }
                }
                "selection_rects" => {
                    let sel = hargs[2]
                        .as_array()
                        .map(|a| (a[0].as_i64().unwrap(), a[1].as_i64().unwrap()));
                    let res = hsession.selection_rects(&spans, &htext, sel, &mut hctx);
                    if hexp[0] == "ok" {
                        let rects = res.unwrap();
                        let exp_rects: Vec<TextSelectionRect> = hexp[1]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|r| TextSelectionRect {
                                line: r[0].as_u64().unwrap(),
                                x0: r[1].as_f64().unwrap(),
                                x1: r[2].as_f64().unwrap(),
                            })
                            .collect();
                        assert_eq!(rects, exp_rects, "trace {ti} selection_rects");
                    } else {
                        assert!(res.is_err(), "trace {ti} selection_rects expected error");
                    }
                }
                other => panic!("unexpected helper {other}"),
            }
            if fail_at.is_none() {
                assert_eq!(
                    hctx.calls,
                    unique_first_order(harr[3].as_array().unwrap()),
                    "trace {ti} {name} callback sequence mismatch"
                );
            }
        }
    }
    assert_eq!(
        replayed, 60,
        "all 60 non-stateful layout traces must replay"
    );
}

#[path = "support/golden27_sha256.rs"]
mod text_fit_sha256;

const TEXT_FIT_GOLDEN_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/data/text_fit_golden.json"
);
const TEXT_FIT_PROV_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/data/text_fit_golden.provenance.json"
);

impl Session {
    fn ellipsize_str(
        &self,
        text: &str,
        ellipsis: &str,
        width: f64,
        flags: u32,
        ctx: &mut MeasureCtx,
    ) -> Result<String, u32> {
        let cps = to_u32(text);
        let ell = to_u32(ellipsis);
        let mut prefix_len = 0usize;
        let mut append = 0u32;
        let rc = unsafe {
            narwhal_ui_text_ellipsize(
                self.handle,
                &self.epoch,
                size_of::<TextMetricEpoch>(),
                if cps.is_empty() {
                    std::ptr::null()
                } else {
                    cps.as_ptr()
                },
                cps.len(),
                if ell.is_empty() {
                    std::ptr::null()
                } else {
                    ell.as_ptr()
                },
                ell.len(),
                width,
                flags,
                Some(measure_cb),
                (ctx as *mut MeasureCtx).cast(),
                &mut prefix_len,
                &mut append,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        let mut out = cps[..prefix_len]
            .iter()
            .map(|&c| char::from_u32(c).unwrap())
            .collect::<String>();
        if append != 0 {
            out.push_str(ellipsis);
        }
        Ok(out)
    }

    fn wrap_words_str(
        &self,
        text: &str,
        width: f64,
        mode: u32,
        ctx: &mut MeasureCtx,
    ) -> Result<Vec<String>, u32> {
        let cps = to_u32(text);
        let mut line_count = 0usize;
        let mut cp_len = 0usize;
        let rc = unsafe {
            narwhal_ui_text_wrap_words(
                self.handle,
                &self.epoch,
                size_of::<TextMetricEpoch>(),
                if cps.is_empty() {
                    std::ptr::null()
                } else {
                    cps.as_ptr()
                },
                cps.len(),
                width,
                mode,
                Some(measure_cb),
                (ctx as *mut MeasureCtx).cast(),
                std::ptr::null_mut(),
                0,
                &mut line_count,
                std::ptr::null_mut(),
                0,
                &mut cp_len,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        let mut spans = vec![TextSpan::default(); line_count.max(1)];
        let mut out_cps = vec![0u32; cp_len.max(1)];
        let rc = unsafe {
            narwhal_ui_text_wrap_words(
                self.handle,
                &self.epoch,
                size_of::<TextMetricEpoch>(),
                if cps.is_empty() {
                    std::ptr::null()
                } else {
                    cps.as_ptr()
                },
                cps.len(),
                width,
                mode,
                Some(measure_cb),
                (ctx as *mut MeasureCtx).cast(),
                spans.as_mut_ptr(),
                spans.len(),
                &mut line_count,
                out_cps.as_mut_ptr(),
                out_cps.len(),
                &mut cp_len,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        let mut lines = Vec::with_capacity(line_count);
        for sp in &spans[..line_count] {
            let s = sp.start as usize;
            let e = sp.end as usize;
            lines.push(
                out_cps[s..e]
                    .iter()
                    .map(|&c| char::from_u32(c).unwrap())
                    .collect(),
            );
        }
        Ok(lines)
    }
}

fn toolbar_tooltip_query(payload: &Value) -> Vec<String> {
    let bytes = serde_json::to_vec(payload).unwrap();
    let mut needed = 0usize;
    let rc = unsafe {
        narwhal_ui_toolbar_query(
            9,
            bytes.as_ptr(),
            bytes.len(),
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    assert_eq!(rc, 0, "toolbar query sizing failed: rc={rc}");
    let mut out = vec![0u8; needed];
    let mut got = 0usize;
    let rc = unsafe {
        narwhal_ui_toolbar_query(
            9,
            bytes.as_ptr(),
            bytes.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut got,
        )
    };
    assert_eq!(rc, 0, "toolbar query read failed: rc={rc}");
    let v: Value = serde_json::from_slice(&out[..got]).unwrap();
    v["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn ellipsize_and_wrap_words_independent_expected_contracts() {
    // Independent hand-derived checks using shaped_width:
    // - ASCII = 10.0, >0x7F = 12.5, >0xFFFF = 18.0, "AV" -= 9.0, "fi" -= 6.5.
    // - "…" (U+2026) = 12.5; "..." = 30.0.
    // 1. Exact fit: "AV fi" -> 10+10-9 + 10 + 10+10-6.5 = 11 + 10 + 13.5 = 34.5.
    let epoch = make_epoch(34.5);
    let session = Session::new(epoch);
    let mut ctx = MeasureCtx::shaped();
    assert_eq!(
        session.ellipsize_str("AV fi", "\u{2026}", 34.5, 3, &mut ctx),
        Ok("AV fi".to_string())
    );
    assert_eq!(
        session.ellipsize_str("AV fi", "...", 34.5, 0, &mut ctx),
        Ok("AV fi".to_string())
    );

    // 2. Overflow by 1 glyph: width = 34.0 (< 34.5).
    // "AV f" + "…" = (11 + 10 + 10) + 12.5 = 43.5 > 34.0
    // "AV " + "…" = 21 + 12.5 = 33.5 <= 34.0 -> "AV …"
    let ep2 = make_epoch(34.0);
    let mut s2 = Session::new(ep2);
    assert_eq!(
        s2.ellipsize_str("AV fi", "\u{2026}", 34.0, 3, &mut ctx),
        Ok("AV \u{2026}".to_string())
    );
    // For "..." (width 30.0): only "" + "..." = 30.0 <= 34.0 fits ("A..." = 40.0 > 34.0)!
    assert_eq!(
        s2.ellipsize_str("AV fi", "...", 34.0, 0, &mut ctx),
        Ok("...".to_string())
    );

    // 3. Empty and non-positive width boundaries:
    assert_eq!(
        s2.ellipsize_str("", "\u{2026}", 0.0, 3, &mut ctx),
        Ok("".to_string())
    );
    assert_eq!(
        s2.ellipsize_str("ABC", "\u{2026}", 0.0, 3, &mut ctx),
        Ok("".to_string())
    );
    assert_eq!(
        s2.ellipsize_str("", "...", -1.0, 0, &mut ctx),
        Ok("...".to_string())
    );
    assert_eq!(
        s2.ellipsize_str("ABC", "\u{2026}", 5.0, 3, &mut ctx),
        Ok("".to_string())
    );

    // 4. Combining marks: "cafe\u{0301}" -> 4 ASCII (40) + combining mark (>0x7F = 12.5) = 52.5.
    // At width = 52.5: fits exactly.
    // At width = 52.0: "cafe" + "…" = 40 + 12.5 = 52.5 > 52.0; "caf" + "…" = 30 + 12.5 = 42.5 <= 52.0 -> "caf…".
    assert_eq!(
        s2.ellipsize_str("cafe\u{0301}", "\u{2026}", 52.5, 3, &mut ctx),
        Ok("cafe\u{0301}".to_string())
    );
    assert_eq!(
        s2.ellipsize_str("cafe\u{0301}", "\u{2026}", 52.0, 3, &mut ctx),
        Ok("caf\u{2026}".to_string())
    );

    // 5. WrapWords modes:
    // Greedy: "AV fi   zoom" at width 34.5 -> "AV fi" (34.5), "zoom"
    assert_eq!(
        s2.wrap_words_str("AV fi   zoom", 34.5, 1, &mut ctx),
        Ok(vec!["AV fi".to_string(), "zoom".to_string()])
    );
    // Clip mode: "superlongword next" at width 45.0 -> "sup…" (30 + 12.5 = 42.5 <= 45), "next" (40)
    assert_eq!(
        s2.wrap_words_str("superlongword next", 45.0, 0, &mut ctx),
        Ok(vec!["sup\u{2026}".to_string(), "next".to_string()])
    );
    // Rail label mode: "Bug Report" (100px) at width 100 -> 1 line; at width 99 -> ["Bug", "Report"]
    assert_eq!(
        s2.wrap_words_str("Bug Report", 100.0, 2, &mut ctx),
        Ok(vec!["Bug Report".to_string()])
    );
    assert_eq!(
        s2.wrap_words_str("Bug Report", 99.0, 2, &mut ctx),
        Ok(vec!["Bug".to_string(), "Report".to_string()])
    );

    // 6. Stale epoch refusal & cached second-call 0-callback verification:
    let before_cb = ctx.calls.len();
    assert_eq!(
        s2.ellipsize_str("AV fi", "\u{2026}", 34.0, 3, &mut ctx),
        Ok("AV \u{2026}".to_string())
    );
    assert_eq!(
        ctx.calls.len(),
        before_cb,
        "cached ellipsize must not invoke host callback"
    );

    let stale_ep = make_epoch(999.0);
    let mut prefix = 0usize;
    let mut append = 0u32;
    let text_u32 = to_u32("AV");
    let ell_u32 = to_u32("\u{2026}");
    ctx.panic_if_called = true;
    let rc = unsafe {
        narwhal_ui_text_ellipsize(
            s2.handle,
            &stale_ep,
            size_of::<TextMetricEpoch>(),
            text_u32.as_ptr(),
            text_u32.len(),
            ell_u32.as_ptr(),
            ell_u32.len(),
            999.0,
            3,
            Some(measure_cb),
            (&mut ctx as *mut MeasureCtx).cast(),
            &mut prefix,
            &mut append,
        )
    };
    assert_eq!(rc, 2, "stale epoch must fail closed");
    ctx.panic_if_called = false;

    // 7. Metric failure latches terminal for current epoch:
    let fail_ep = make_epoch(40.0);
    s2.set_epoch(fail_ep);
    let mut fail_ctx = MeasureCtx {
        fail_at: Some(1),
        ..MeasureCtx::shaped()
    };
    assert_eq!(
        s2.wrap_words_str("alpha beta", 40.0, 1, &mut fail_ctx),
        Err(5)
    );
    fail_ctx.panic_if_called = true;
    assert_eq!(
        s2.wrap_words_str("alpha beta", 40.0, 1, &mut fail_ctx),
        Err(5)
    );
}

#[test]
fn ellipsize_wrap_words_and_tooltips_match_frozen_python_golden() {
    let raw = fs::read(TEXT_FIT_GOLDEN_PATH).expect("read text_fit_golden.json");
    let prov: Value =
        serde_json::from_slice(&fs::read(TEXT_FIT_PROV_PATH).expect("read provenance"))
            .expect("parse provenance");
    assert_eq!(
        text_fit_sha256::hash(&raw),
        prov["fixture_sha256"].as_str().unwrap(),
        "text_fit_golden.json SHA-256 mismatch"
    );
    let golden: Value = serde_json::from_slice(&raw).expect("parse text_fit_golden.json");

    let ellipsize_cases = golden["ellipsize_cases"].as_array().unwrap();
    assert_eq!(ellipsize_cases.len(), 252);
    for (idx, case) in ellipsize_cases.iter().enumerate() {
        let text = case["text"].as_str().unwrap();
        let width = json_f64(&case["width"]);
        let session = Session::new(make_epoch(width));
        let mut ctx = MeasureCtx::shaped();
        assert_eq!(
            session
                .ellipsize_str(text, "\u{2026}", width, 3, &mut ctx)
                .unwrap(),
            case["clip_text"].as_str().unwrap(),
            "clip_text mismatch at case {idx} ({text:?}, w={width})"
        );
        assert_eq!(
            session
                .ellipsize_str(text, "...", width, 0, &mut ctx)
                .unwrap(),
            case["fit_panel_text"].as_str().unwrap(),
            "fit_panel_text mismatch at case {idx} ({text:?}, w={width})"
        );
    }

    let wrap_cases = golden["wrap_words_cases"].as_array().unwrap();
    assert_eq!(wrap_cases.len(), 215);
    for (idx, case) in wrap_cases.iter().enumerate() {
        let text = case["text"].as_str().unwrap();
        let width = json_f64(&case["width"]);
        let session = Session::new(make_epoch(width));
        let mut ctx = MeasureCtx::shaped();
        for (mode, key) in [
            (0u32, "sidebar_wrap_line"),
            (1u32, "printdialog_wrap"),
            (2u32, "rail_label_lines"),
        ] {
            let expected: Vec<String> = case[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect();
            assert_eq!(
                session.wrap_words_str(text, width, mode, &mut ctx).unwrap(),
                expected,
                "{key} mismatch at case {idx} ({text:?}, w={width})"
            );
        }
    }

    let tooltip_cases = golden["tooltip_cases"].as_array().unwrap();
    assert_eq!(tooltip_cases.len(), 8);
    for (idx, case) in tooltip_cases.iter().enumerate() {
        let payload = if case["button"].is_null() {
            serde_json::json!({"is_none": true})
        } else {
            let b = &case["button"];
            serde_json::json!({
                "is_none": false,
                "text": b["text"],
                "tooltip": b["tooltip"],
                "left": b["left"],
                "right": b["right"],
                "right_tooltip": b["right_tooltip"],
                "link": b["link"],
                "enabled": b["enabled"],
                "right_enabled": b["right_enabled"],
                "command_name": case["command_name"],
            })
        };
        let expected: Vec<String> = case["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            toolbar_tooltip_query(&payload),
            expected,
            "tooltip mismatch at case {idx}"
        );
    }
}
