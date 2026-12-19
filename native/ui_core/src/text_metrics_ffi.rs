//! C ABI for exact host-substring text metrics and layout (Text Layout ABI 1, #213).
//!
//! GPL-3.0-or-later.
//!
//! Status codes:
//! - `0`: success
//! - `1`: bad descriptor, null/unaligned/aliasing pointer, invalid epoch, or bad argument
//! - `2`: stale/closed handle or stale/mismatched epoch (fail-closed)
//! - `3`: capacity or resource bound exceeded (no partial writes to output arrays)
//! - `4`: handle busy (re-entrant callback) or poisoned registry
//! - `5`: host measurement failure or non-finite width (terminal for current epoch)
//! - `6`: layout `NoSpans` (Python `IndexError`)
//! - `7`: layout `IndexOutOfRange` (Python `IndexError`)
//! - `8`: layout `NoProgress` (Python `ValueError`)
//!
//! No Rust mutex is ever held while invoking the host `NarwhalTextMeasure` callback.

use crate::layout_algorithm::{LayoutError, WrapWordsMode, ELLIPSIZE_FLAG_MASK};
use crate::text_metrics::{TextMetricCache, TextMetricEpoch, TextMetricError, TextMetricStats};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

const MAX_HANDLES: usize = 65536;
const MAX_TEXT_LEN: usize = 16 * 1024 * 1024;
const MAX_SPANS: usize = 16 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextSpan {
    pub start: i64,
    pub end: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextSelectionRect {
    pub line: u64,
    pub x0: f64,
    pub x1: f64,
}

pub type NarwhalTextMeasure = unsafe extern "C" fn(
    text: *const u32,
    len: usize,
    user_data: *mut c_void,
    out_width: *mut f64,
) -> u32;

const _: () = {
    assert!(std::mem::size_of::<TextMetricEpoch>() == 64);
    assert!(std::mem::align_of::<TextMetricEpoch>() == 8);
    assert!(std::mem::size_of::<TextMetricStats>() == 48);
    assert!(std::mem::align_of::<TextMetricStats>() == 8);
    assert!(std::mem::size_of::<TextSpan>() == 16);
    assert!(std::mem::align_of::<TextSpan>() == 8);
    assert!(std::mem::size_of::<TextSelectionRect>() == 24);
    assert!(std::mem::align_of::<TextSelectionRect>() == 8);
};

#[derive(Default)]
struct Registry {
    next: u64,
    entries: BTreeMap<u64, Option<TextMetricCache>>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

fn registry() -> &'static Mutex<Registry> {
    REGISTRY.get_or_init(Default::default)
}

#[inline]
fn is_aligned<T>(ptr: *const T) -> bool {
    (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

#[inline]
fn byte_range<T>(ptr: *const T, count: usize) -> Option<(usize, usize)> {
    if count == 0 || ptr.is_null() {
        return Some((0, 0));
    }
    let bytes = count.checked_mul(std::mem::size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn status_of(err: TextMetricError) -> u32 {
    match err {
        TextMetricError::InvalidEpoch => 1,
        TextMetricError::StaleEpoch => 2,
        TextMetricError::MetricFailed => 5,
        TextMetricError::Layout(LayoutError::NoSpans) => 6,
        TextMetricError::Layout(LayoutError::IndexOutOfRange) => 7,
        TextMetricError::Layout(LayoutError::NoProgress) => 8,
        TextMetricError::Layout(LayoutError::MetricFailed) => 5,
    }
}

/// Checkout guard that removes a cache from the registry before running host callbacks
/// and unconditionally restores it on drop (never holding the mutex during callbacks).
struct CheckedOut {
    handle: u64,
    cache: Option<TextMetricCache>,
}

impl CheckedOut {
    fn acquire(handle: u64) -> Result<Self, u32> {
        let Ok(mut reg) = registry().lock() else {
            return Err(4);
        };
        let Some(slot) = reg.entries.get_mut(&handle) else {
            return Err(2);
        };
        let Some(cache) = slot.take() else {
            return Err(4);
        };
        Ok(Self {
            handle,
            cache: Some(cache),
        })
    }

    fn cache_mut(&mut self) -> Result<&mut TextMetricCache, u32> {
        self.cache.as_mut().ok_or(4)
    }
}

impl Drop for CheckedOut {
    fn drop(&mut self) {
        if let Some(cache) = self.cache.take() {
            if let Ok(mut reg) = registry().lock() {
                if let Some(slot) = reg.entries.get_mut(&self.handle) {
                    *slot = Some(cache);
                }
            }
        }
    }
}

unsafe fn read_epoch(epoch: *const TextMetricEpoch, epoch_bytes: usize) -> Option<TextMetricEpoch> {
    if epoch.is_null()
        || !is_aligned(epoch)
        || epoch_bytes != std::mem::size_of::<TextMetricEpoch>()
    {
        return None;
    }
    Some(*epoch)
}

unsafe fn read_text<'a>(text: *const u32, text_len: usize) -> Result<&'a [u32], u32> {
    if text_len > MAX_TEXT_LEN {
        return Err(3);
    }
    if text_len == 0 {
        return Ok(&[]);
    }
    if text.is_null() || !is_aligned(text) {
        return Err(1);
    }
    let slice = std::slice::from_raw_parts(text, text_len);
    if slice.iter().any(|&c| c > 0x10ffff) {
        return Err(1);
    }
    Ok(slice)
}

unsafe fn read_spans(spans: *const TextSpan, span_count: usize) -> Result<Vec<(i64, i64)>, u32> {
    if span_count > MAX_SPANS {
        return Err(3);
    }
    if span_count == 0 {
        return Ok(Vec::new());
    }
    if spans.is_null() || !is_aligned(spans) {
        return Err(1);
    }
    let slice = std::slice::from_raw_parts(spans, span_count);
    Ok(slice.iter().map(|s| (s.start, s.end)).collect())
}

fn invoke_host_measure(
    measure: NarwhalTextMeasure,
    user_data: *mut c_void,
    slice: &[u32],
) -> Result<f64, ()> {
    let mut width = 0.0f64;
    let ptr = if slice.is_empty() {
        std::ptr::null()
    } else {
        slice.as_ptr()
    };
    let rc = unsafe { measure(ptr, slice.len(), user_data, &mut width) };
    if rc == 0 && width.is_finite() {
        Ok(width)
    } else {
        Err(())
    }
}

#[no_mangle]
pub extern "C" fn narwhal_ui_text_layout_abi() -> u32 {
    1
}

/// Create a new text metric cache bound to `epoch`.
///
/// # Safety
/// `epoch` and `out_handle` must be valid, aligned, non-overlapping pointers for the call.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_text_metrics_create(
    epoch: *const TextMetricEpoch,
    epoch_bytes: usize,
    out_handle: *mut u64,
) -> u32 {
    if out_handle.is_null() || !is_aligned(out_handle) {
        return 1;
    }
    let Some(ep) = read_epoch(epoch, epoch_bytes) else {
        return 1;
    };
    let Some(ep_r) = byte_range(epoch, 1) else {
        return 1;
    };
    let Some(out_r) = byte_range(out_handle, 1) else {
        return 1;
    };
    if overlaps(ep_r, out_r) {
        return 1;
    }
    let cache = match TextMetricCache::new(ep) {
        Ok(c) => c,
        Err(e) => return status_of(e),
    };
    let Ok(mut reg) = registry().lock() else {
        return 4;
    };
    if reg.entries.len() >= MAX_HANDLES {
        return 3;
    }
    let Some(id) = reg.next.checked_add(1) else {
        return 3;
    };
    reg.next = id;
    reg.entries.insert(id, Some(cache));
    *out_handle = id;
    0
}

/// Explicitly update the active epoch of a text metric cache. Any changed field clears
/// cached metrics and resets any terminal failure latch.
///
/// # Safety
/// `epoch` must be valid and aligned for one `TextMetricEpoch`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_text_metrics_set_epoch(
    handle: u64,
    epoch: *const TextMetricEpoch,
    epoch_bytes: usize,
) -> u32 {
    let Some(ep) = read_epoch(epoch, epoch_bytes) else {
        return 1;
    };
    let Ok(mut reg) = registry().lock() else {
        return 4;
    };
    let Some(slot) = reg.entries.get_mut(&handle) else {
        return 2;
    };
    let Some(cache) = slot.as_mut() else {
        return 4;
    };
    match cache.set_epoch(ep) {
        Ok(_) => 0,
        Err(e) => status_of(e),
    }
}

/// Read cache/callback/reset/rejection statistics for `handle`.
///
/// # Safety
/// `out_stats` must be valid and aligned for one `TextMetricStats`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_text_metrics_stats(
    handle: u64,
    out_stats: *mut TextMetricStats,
    stats_bytes: usize,
) -> u32 {
    if out_stats.is_null()
        || !is_aligned(out_stats)
        || stats_bytes != std::mem::size_of::<TextMetricStats>()
    {
        return 1;
    }
    let Ok(reg) = registry().lock() else {
        return 4;
    };
    let Some(slot) = reg.entries.get(&handle) else {
        return 2;
    };
    let Some(cache) = slot.as_ref() else {
        return 4;
    };
    *out_stats = cache.stats();
    0
}

/// Destroy a text metric cache handle.
#[no_mangle]
pub extern "C" fn narwhal_ui_text_metrics_destroy(handle: u64) -> u32 {
    let Ok(mut reg) = registry().lock() else {
        return 4;
    };
    match reg.entries.get(&handle) {
        None => 2,
        Some(None) => 4,
        Some(Some(_)) => {
            reg.entries.remove(&handle);
            0
        }
    }
}

/// Wrap `text` to `width` using exact host-substring metrics bound to `epoch`.
///
/// Sizing query: pass `out_spans = NULL, span_capacity = 0` with nonnull `out_count`.
///
/// # Safety
/// All nonnull pointers must be valid, aligned, and non-overlapping for the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_text_wrap_spans(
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
) -> u32 {
    if out_count.is_null() || !is_aligned(out_count) {
        return 1;
    }
    if (span_capacity > 0 && out_spans.is_null())
        || (!out_spans.is_null() && !is_aligned(out_spans))
    {
        return 1;
    }
    let Some(ep) = read_epoch(epoch, epoch_bytes) else {
        return 1;
    };
    let Some(measure_fn) = measure else {
        return 1;
    };
    let Some(ep_r) = byte_range(epoch, 1) else {
        return 1;
    };
    let Some(text_r) = byte_range(text, text_len) else {
        return 1;
    };
    let Some(spans_r) = byte_range(out_spans, span_capacity) else {
        return 1;
    };
    let Some(cnt_r) = byte_range(out_count, 1) else {
        return 1;
    };
    if overlaps(spans_r, cnt_r)
        || overlaps(spans_r, ep_r)
        || overlaps(spans_r, text_r)
        || overlaps(cnt_r, ep_r)
        || overlaps(cnt_r, text_r)
    {
        return 1;
    }
    *out_count = 0;

    let text_slice = match read_text(text, text_len) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let mut checked = match CheckedOut::acquire(handle) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let Ok(cache) = checked.cache_mut() else {
        return 4;
    };
    let spans = match cache.wrap_spans(ep, text_slice, width, |s| {
        invoke_host_measure(measure_fn, user_data, s)
    }) {
        Ok(s) => s,
        Err(e) => return status_of(e),
    };
    *out_count = spans.len();
    if out_spans.is_null() && span_capacity == 0 {
        return 0;
    }
    if span_capacity < spans.len() {
        return 3;
    }
    for (i, &(start, end)) in spans.iter().enumerate() {
        out_spans.add(i).write(TextSpan { start, end });
    }
    0
}

/// Compute `(x, line)` of the caret at `index` using exact host-substring metrics.
///
/// # Safety
/// All nonnull pointers must be valid, aligned, and non-overlapping for the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_text_caret_xy(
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
) -> u32 {
    if out_x.is_null() || !is_aligned(out_x) || out_line.is_null() || !is_aligned(out_line) {
        return 1;
    }
    let Some(measure_fn) = measure else {
        return 1;
    };
    let Some(ep_r) = byte_range(epoch, 1) else {
        return 1;
    };
    let Some(spans_r) = byte_range(spans, span_count) else {
        return 1;
    };
    let Some(text_r) = byte_range(text, text_len) else {
        return 1;
    };
    let Some(x_r) = byte_range(out_x, 1) else {
        return 1;
    };
    let Some(line_r) = byte_range(out_line, 1) else {
        return 1;
    };
    if overlaps(x_r, line_r) {
        return 1;
    }
    for out_r in [x_r, line_r] {
        for in_r in [ep_r, spans_r, text_r] {
            if overlaps(out_r, in_r) {
                return 1;
            }
        }
    }
    let Some(ep) = read_epoch(epoch, epoch_bytes) else {
        return 1;
    };
    let text_slice = match read_text(text, text_len) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let span_vec = match read_spans(spans, span_count) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let text_len_i64 = text_len as i64;
    if span_vec
        .iter()
        .any(|&(s, e)| s < 0 || e < s || e > text_len_i64)
    {
        return 3;
    }
    let mut checked = match CheckedOut::acquire(handle) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let Ok(cache) = checked.cache_mut() else {
        return 4;
    };
    match cache.caret_xy(ep, &span_vec, text_slice, index, |s| {
        invoke_host_measure(measure_fn, user_data, s)
    }) {
        Ok((x, line)) => {
            *out_x = x;
            *out_line = line;
            0
        }
        Err(e) => status_of(e),
    }
}

/// Find the text index nearest pixel `x` on visual `line` using exact host-substring metrics.
///
/// # Safety
/// All nonnull pointers must be valid, aligned, and non-overlapping for the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_text_index_at(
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
) -> u32 {
    if out_index.is_null() || !is_aligned(out_index) {
        return 1;
    }
    let Some(measure_fn) = measure else {
        return 1;
    };
    let Some(ep_r) = byte_range(epoch, 1) else {
        return 1;
    };
    let Some(spans_r) = byte_range(spans, span_count) else {
        return 1;
    };
    let Some(text_r) = byte_range(text, text_len) else {
        return 1;
    };
    let Some(idx_r) = byte_range(out_index, 1) else {
        return 1;
    };
    for in_r in [ep_r, spans_r, text_r] {
        if overlaps(idx_r, in_r) {
            return 1;
        }
    }
    let Some(ep) = read_epoch(epoch, epoch_bytes) else {
        return 1;
    };
    let text_slice = match read_text(text, text_len) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let span_vec = match read_spans(spans, span_count) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let text_len_i64 = text_len as i64;
    if span_vec
        .iter()
        .any(|&(s, e)| s < 0 || e < s || e > text_len_i64)
    {
        return 3;
    }
    let mut checked = match CheckedOut::acquire(handle) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let Ok(cache) = checked.cache_mut() else {
        return 4;
    };
    match cache.index_at(ep, &span_vec, text_slice, x, line, |s| {
        invoke_host_measure(measure_fn, user_data, s)
    }) {
        Ok(idx) => {
            *out_index = idx;
            0
        }
        Err(e) => status_of(e),
    }
}

/// Compute highlight rectangles for a selection range using exact host-substring metrics.
///
/// Sizing query: pass `out_rects = NULL, rect_capacity = 0` with nonnull `out_count`.
///
/// # Safety
/// All nonnull pointers must be valid, aligned, and non-overlapping for the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_text_selection_rects(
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
) -> u32 {
    if out_count.is_null() || !is_aligned(out_count) || has_sel > 1 {
        return 1;
    }
    if (rect_capacity > 0 && out_rects.is_null())
        || (!out_rects.is_null() && !is_aligned(out_rects))
    {
        return 1;
    }
    let Some(measure_fn) = measure else {
        return 1;
    };
    let Some(ep_r) = byte_range(epoch, 1) else {
        return 1;
    };
    let Some(spans_r) = byte_range(spans, span_count) else {
        return 1;
    };
    let Some(text_r) = byte_range(text, text_len) else {
        return 1;
    };
    let Some(rects_r) = byte_range(out_rects, rect_capacity) else {
        return 1;
    };
    let Some(cnt_r) = byte_range(out_count, 1) else {
        return 1;
    };
    if overlaps(rects_r, cnt_r) {
        return 1;
    }
    for out_r in [rects_r, cnt_r] {
        for in_r in [ep_r, spans_r, text_r] {
            if overlaps(out_r, in_r) {
                return 1;
            }
        }
    }
    let Some(ep) = read_epoch(epoch, epoch_bytes) else {
        return 1;
    };
    *out_count = 0;

    let text_slice = match read_text(text, text_len) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let span_vec = match read_spans(spans, span_count) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let sel = if has_sel != 0 {
        Some((sel_lo, sel_hi))
    } else {
        None
    };
    let mut checked = match CheckedOut::acquire(handle) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let Ok(cache) = checked.cache_mut() else {
        return 4;
    };
    let rects = match cache.selection_rects(ep, &span_vec, text_slice, sel, |s| {
        invoke_host_measure(measure_fn, user_data, s)
    }) {
        Ok(r) => r,
        Err(e) => return status_of(e),
    };
    *out_count = rects.len();
    if out_rects.is_null() && rect_capacity == 0 {
        return 0;
    }
    if rect_capacity < rects.len() {
        return 3;
    }
    for (i, &(line, x0, x1)) in rects.iter().enumerate() {
        out_rects.add(i).write(TextSelectionRect {
            line: line as u64,
            x0,
            x1,
        });
    }
    0
}

/// Ellipsize `text` to fit within `width` using exact host-substring metrics bound to `epoch`.
///
/// Writes the retained code-point prefix length to `out_prefix_len` and `1` or `0` to
/// `out_append_ellipsis` depending on whether `ellipsis` should be appended.
///
/// # Safety
/// All nonnull pointers must be valid, aligned, and non-overlapping for the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_text_ellipsize(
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
) -> u32 {
    if out_prefix_len.is_null()
        || !is_aligned(out_prefix_len)
        || out_append_ellipsis.is_null()
        || !is_aligned(out_append_ellipsis)
        || (flags & !ELLIPSIZE_FLAG_MASK) != 0
    {
        return 1;
    }
    let Some(measure_fn) = measure else {
        return 1;
    };
    let Some(ep) = read_epoch(epoch, epoch_bytes) else {
        return 1;
    };
    let Some(ep_r) = byte_range(epoch, 1) else {
        return 1;
    };
    let Some(text_r) = byte_range(text, text_len) else {
        return 1;
    };
    let Some(ell_r) = byte_range(ellipsis, ellipsis_len) else {
        return 1;
    };
    let Some(pref_r) = byte_range(out_prefix_len, 1) else {
        return 1;
    };
    let Some(app_r) = byte_range(out_append_ellipsis, 1) else {
        return 1;
    };
    if overlaps(pref_r, app_r) {
        return 1;
    }
    for out_r in [pref_r, app_r] {
        for in_r in [ep_r, text_r, ell_r] {
            if overlaps(out_r, in_r) {
                return 1;
            }
        }
    }

    let text_slice = match read_text(text, text_len) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let ellipsis_slice = match read_text(ellipsis, ellipsis_len) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let mut checked = match CheckedOut::acquire(handle) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let Ok(cache) = checked.cache_mut() else {
        return 4;
    };
    match cache.ellipsize(ep, text_slice, ellipsis_slice, width, flags, |s| {
        invoke_host_measure(measure_fn, user_data, s)
    }) {
        Ok((prefix_len, append)) => {
            *out_prefix_len = prefix_len;
            *out_append_ellipsis = u32::from(append);
            0
        }
        Err(e) => status_of(e),
    }
}

/// Word-wrap or fit `text` to `width` according to `mode` using exact host-substring metrics.
///
/// Mode 0 = clip-wrapped lines (`_sidebar_wrap_line`), mode 1 = greedy word wrap (`printdialog.wrap`),
/// mode 2 = two-line rail label (`_rail_label_lines`).
/// Sizing query: pass `out_spans = NULL, span_capacity = 0, out_codepoints = NULL, cp_capacity = 0`
/// with nonnull `out_line_count` and `out_cp_len`.
///
/// # Safety
/// All nonnull pointers must be valid, aligned, and non-overlapping for the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_text_wrap_words(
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
) -> u32 {
    if out_line_count.is_null()
        || !is_aligned(out_line_count)
        || out_cp_len.is_null()
        || !is_aligned(out_cp_len)
    {
        return 1;
    }
    if (span_capacity > 0 && out_spans.is_null())
        || (!out_spans.is_null() && !is_aligned(out_spans))
        || (cp_capacity > 0 && out_codepoints.is_null())
        || (!out_codepoints.is_null() && !is_aligned(out_codepoints))
    {
        return 1;
    }
    let Some(wrap_mode) = WrapWordsMode::from_u32(mode) else {
        return 1;
    };
    let Some(ep) = read_epoch(epoch, epoch_bytes) else {
        return 1;
    };
    let Some(measure_fn) = measure else {
        return 1;
    };
    let Some(ep_r) = byte_range(epoch, 1) else {
        return 1;
    };
    let Some(text_r) = byte_range(text, text_len) else {
        return 1;
    };
    let Some(spans_r) = byte_range(out_spans, span_capacity) else {
        return 1;
    };
    let Some(cnt_r) = byte_range(out_line_count, 1) else {
        return 1;
    };
    let Some(cps_r) = byte_range(out_codepoints, cp_capacity) else {
        return 1;
    };
    let Some(cplen_r) = byte_range(out_cp_len, 1) else {
        return 1;
    };
    if overlaps(spans_r, cnt_r)
        || overlaps(spans_r, cps_r)
        || overlaps(spans_r, cplen_r)
        || overlaps(cnt_r, cps_r)
        || overlaps(cnt_r, cplen_r)
        || overlaps(cps_r, cplen_r)
    {
        return 1;
    }
    for out_r in [spans_r, cnt_r, cps_r, cplen_r] {
        for in_r in [ep_r, text_r] {
            if overlaps(out_r, in_r) {
                return 1;
            }
        }
    }
    *out_line_count = 0;
    *out_cp_len = 0;

    let text_slice = match read_text(text, text_len) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let mut checked = match CheckedOut::acquire(handle) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let Ok(cache) = checked.cache_mut() else {
        return 4;
    };
    let (cps, spans) = match cache.wrap_words(ep, text_slice, width, wrap_mode, |s| {
        invoke_host_measure(measure_fn, user_data, s)
    }) {
        Ok(res) => res,
        Err(e) => return status_of(e),
    };
    *out_line_count = spans.len();
    *out_cp_len = cps.len();
    if out_spans.is_null() && span_capacity == 0 && out_codepoints.is_null() && cp_capacity == 0 {
        return 0;
    }
    if span_capacity < spans.len() || cp_capacity < cps.len() {
        return 3;
    }
    for (i, &(start, end)) in spans.iter().enumerate() {
        out_spans.add(i).write(TextSpan { start, end });
    }
    for (i, &cp) in cps.iter().enumerate() {
        out_codepoints.add(i).write(cp);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn test_kerned_measure(
        text: *const u32,
        len: usize,
        user_data: *mut c_void,
        out_width: *mut f64,
    ) -> u32 {
        if !user_data.is_null() {
            let counter = &mut *(user_data as *mut usize);
            *counter += 1;
        }
        let slice = if len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(text, len)
        };
        let av = slice.windows(2).filter(|w| *w == [65, 86]).count() as f64;
        *out_width = slice.len() as f64 * 10.0 - av * 9.0;
        0
    }

    unsafe extern "C" fn reentrant_measure(
        _text: *const u32,
        _len: usize,
        user_data: *mut c_void,
        out_width: *mut f64,
    ) -> u32 {
        let handle = *(user_data as *const u64);
        let mut stats = TextMetricStats::default();
        // Calling back into the same handle while checked out must fail with 4 (busy), not deadlock.
        let rc = narwhal_ui_text_metrics_stats(
            handle,
            &mut stats,
            std::mem::size_of::<TextMetricStats>(),
        );
        assert_eq!(rc, 4);
        *out_width = 10.0;
        0
    }

    fn sample_epoch(width: f64) -> TextMetricEpoch {
        TextMetricEpoch {
            font_instance: 7,
            font_revision: 1,
            size_bits: 12.0f64.to_bits(),
            dpi_scale_bits: 1.0f64.to_bits(),
            style_revision: 1,
            shaping_epoch: 1,
            text_revision: 1,
            wrap_width_bits: width.to_bits(),
        }
    }

    #[test]
    fn ffi_lifecycle_sizing_cache_and_reentrancy() {
        assert_eq!(narwhal_ui_text_layout_abi(), 1);
        let ep = sample_epoch(35.0);
        let mut handle = 0u64;
        assert_eq!(
            unsafe {
                narwhal_ui_text_metrics_create(
                    &ep,
                    std::mem::size_of::<TextMetricEpoch>(),
                    &mut handle,
                )
            },
            0
        );
        assert_ne!(handle, 0);

        let text: Vec<u32> = "AV AV\nAVVV".chars().map(u32::from).collect();
        let mut calls = 0usize;
        let mut count = 0usize;
        // Sizing query
        assert_eq!(
            unsafe {
                narwhal_ui_text_wrap_spans(
                    handle,
                    &ep,
                    std::mem::size_of::<TextMetricEpoch>(),
                    text.as_ptr(),
                    text.len(),
                    35.0,
                    Some(test_kerned_measure),
                    (&mut calls as *mut usize).cast(),
                    std::ptr::null_mut(),
                    0,
                    &mut count,
                )
            },
            0
        );
        assert!(count >= 2);
        let first_calls = calls;
        assert!(first_calls > 0);

        // Actual fill uses cached metrics -> 0 additional host callbacks!
        let mut spans = vec![TextSpan::default(); count];
        assert_eq!(
            unsafe {
                narwhal_ui_text_wrap_spans(
                    handle,
                    &ep,
                    std::mem::size_of::<TextMetricEpoch>(),
                    text.as_ptr(),
                    text.len(),
                    35.0,
                    Some(test_kerned_measure),
                    (&mut calls as *mut usize).cast(),
                    spans.as_mut_ptr(),
                    spans.len(),
                    &mut count,
                )
            },
            0
        );
        assert_eq!(calls, first_calls);

        // Re-entrancy guard does not deadlock.
        let mut ep2 = ep;
        ep2.text_revision += 1;
        assert_eq!(
            unsafe {
                narwhal_ui_text_metrics_set_epoch(
                    handle,
                    &ep2,
                    std::mem::size_of::<TextMetricEpoch>(),
                )
            },
            0
        );
        let mut x = 0.0;
        let mut line = 0usize;
        assert_eq!(
            unsafe {
                narwhal_ui_text_caret_xy(
                    handle,
                    &ep2,
                    std::mem::size_of::<TextMetricEpoch>(),
                    spans.as_ptr(),
                    spans.len(),
                    text.as_ptr(),
                    text.len(),
                    2,
                    Some(reentrant_measure),
                    (&handle as *const u64).cast_mut().cast(),
                    &mut x,
                    &mut line,
                )
            },
            0
        );
        assert_eq!(x, 10.0);

        // Out-of-range span (e.g. (0, i64::MAX)) must be rejected before looping in index_at.
        let bad_span = [TextSpan {
            start: 0,
            end: i64::MAX,
        }];
        let mut out_idx = -1i64;
        assert_eq!(
            unsafe {
                narwhal_ui_text_index_at(
                    handle,
                    &ep2,
                    std::mem::size_of::<TextMetricEpoch>(),
                    bad_span.as_ptr(),
                    bad_span.len(),
                    text.as_ptr(),
                    1,
                    0.0,
                    0,
                    Some(test_kerned_measure),
                    std::ptr::null_mut(),
                    &mut out_idx,
                )
            },
            3
        );
        assert_eq!(out_idx, -1);

        assert_eq!(narwhal_ui_text_metrics_destroy(handle), 0);
        assert_eq!(narwhal_ui_text_metrics_destroy(handle), 2);
    }

    #[test]
    fn ffi_rejects_overlapping_input_and_output_pointers() {
        let mut ep = sample_epoch(45.0);
        let mut handle = 0u64;
        assert_eq!(
            unsafe {
                narwhal_ui_text_metrics_create(
                    &ep,
                    std::mem::size_of::<TextMetricEpoch>(),
                    &mut handle,
                )
            },
            0
        );
        let text: Vec<u32> = "AV".chars().map(u32::from).collect();
        let spans = [TextSpan { start: 0, end: 2 }];
        let mut line = 99usize;
        let mut rects = [TextSelectionRect::default(); 1];

        // caret_xy: out_x overlapping epoch must return 1 without mutating epoch or out_line.
        let ep_before = ep;
        assert_eq!(
            unsafe {
                narwhal_ui_text_caret_xy(
                    handle,
                    &ep,
                    std::mem::size_of::<TextMetricEpoch>(),
                    spans.as_ptr(),
                    spans.len(),
                    text.as_ptr(),
                    text.len(),
                    1,
                    Some(test_kerned_measure),
                    std::ptr::null_mut(),
                    (&mut ep as *mut TextMetricEpoch).cast::<f64>(),
                    &mut line,
                )
            },
            1
        );
        assert_eq!(ep, ep_before);
        assert_eq!(line, 99);

        // index_at: out_index overlapping spans must return 1 without mutating spans.
        let mut mut_spans = [TextSpan { start: 0, end: 2 }];
        assert_eq!(
            unsafe {
                narwhal_ui_text_index_at(
                    handle,
                    &ep,
                    std::mem::size_of::<TextMetricEpoch>(),
                    mut_spans.as_ptr(),
                    mut_spans.len(),
                    text.as_ptr(),
                    text.len(),
                    5.0,
                    0,
                    Some(test_kerned_measure),
                    std::ptr::null_mut(),
                    mut_spans.as_mut_ptr().cast::<i64>(),
                )
            },
            1
        );
        assert_eq!(mut_spans[0], TextSpan { start: 0, end: 2 });

        // selection_rects: out_count overlapping epoch must return 1 BEFORE zeroing *out_count.
        assert_eq!(
            unsafe {
                narwhal_ui_text_selection_rects(
                    handle,
                    &ep,
                    std::mem::size_of::<TextMetricEpoch>(),
                    spans.as_ptr(),
                    spans.len(),
                    text.as_ptr(),
                    text.len(),
                    1,
                    0,
                    2,
                    Some(test_kerned_measure),
                    std::ptr::null_mut(),
                    rects.as_mut_ptr(),
                    rects.len(),
                    (&mut ep as *mut TextMetricEpoch).cast::<usize>(),
                )
            },
            1
        );
        assert_eq!(ep, ep_before);

        // ellipsize: bad flags (4) -> 1; out_prefix_len overlapping epoch -> 1.
        let mut prefix_len = 99usize;
        let mut append_ell = 99u32;
        let ell = [0x2026u32];
        assert_eq!(
            unsafe {
                narwhal_ui_text_ellipsize(
                    handle,
                    &ep,
                    std::mem::size_of::<TextMetricEpoch>(),
                    text.as_ptr(),
                    text.len(),
                    ell.as_ptr(),
                    ell.len(),
                    10.0,
                    4,
                    Some(test_kerned_measure),
                    std::ptr::null_mut(),
                    &mut prefix_len,
                    &mut append_ell,
                )
            },
            1
        );
        assert_eq!(
            unsafe {
                narwhal_ui_text_ellipsize(
                    handle,
                    &ep,
                    std::mem::size_of::<TextMetricEpoch>(),
                    text.as_ptr(),
                    text.len(),
                    ell.as_ptr(),
                    ell.len(),
                    10.0,
                    3,
                    Some(test_kerned_measure),
                    std::ptr::null_mut(),
                    (&mut ep as *mut TextMetricEpoch).cast::<usize>(),
                    &mut append_ell,
                )
            },
            1
        );
        assert_eq!(prefix_len, 99);
        assert_eq!(append_ell, 99);

        // wrap_words: bad mode (99) -> 1; sizing query and too-small capacity -> 3.
        let mut line_count = 0usize;
        let mut cp_len = 0usize;
        let words: Vec<u32> = "hello world".chars().map(u32::from).collect();
        assert_eq!(
            unsafe {
                narwhal_ui_text_wrap_words(
                    handle,
                    &ep,
                    std::mem::size_of::<TextMetricEpoch>(),
                    words.as_ptr(),
                    words.len(),
                    45.0,
                    99,
                    Some(test_kerned_measure),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                    &mut line_count,
                    std::ptr::null_mut(),
                    0,
                    &mut cp_len,
                )
            },
            1
        );
        assert_eq!(
            unsafe {
                narwhal_ui_text_wrap_words(
                    handle,
                    &ep,
                    std::mem::size_of::<TextMetricEpoch>(),
                    words.as_ptr(),
                    words.len(),
                    45.0,
                    1,
                    Some(test_kerned_measure),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                    &mut line_count,
                    std::ptr::null_mut(),
                    0,
                    &mut cp_len,
                )
            },
            0
        );
        assert_eq!(line_count, 2);
        assert_eq!(cp_len, 10);
        let mut one_span = [TextSpan::default(); 1];
        let mut small_cps = [0u32; 4];
        assert_eq!(
            unsafe {
                narwhal_ui_text_wrap_words(
                    handle,
                    &ep,
                    std::mem::size_of::<TextMetricEpoch>(),
                    words.as_ptr(),
                    words.len(),
                    45.0,
                    1,
                    Some(test_kerned_measure),
                    std::ptr::null_mut(),
                    one_span.as_mut_ptr(),
                    1,
                    &mut line_count,
                    small_cps.as_mut_ptr(),
                    4,
                    &mut cp_len,
                )
            },
            3
        );

        assert_eq!(narwhal_ui_text_metrics_destroy(handle), 0);
    }
}
