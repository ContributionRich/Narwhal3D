//! Exact host-substring text metric provider and fail-closed epoch cache (#213).
//!
//! GPL-3.0-or-later.
//!
//! Design invariants:
//! - Every measurement key is the exact full code-point substring (`&[u32]`).
//!   Per-character widths are NEVER summed as a substitute for shaped substring width.
//! - A complete `TextMetricEpoch` (font instance, font revision, font size, DPI/UI scale,
//!   style revision, shaping epoch, text revision, wrap width) qualifies every cached entry.
//! - Changing any epoch field via `set_epoch` invalidates all cached metrics and clears
//!   any terminal failure latch.
//! - Calling layout with an epoch that does not match the active cache epoch fails closed
//!   with `TextMetricError::StaleEpoch` without serving cached metrics or invoking callbacks.
//! - A host measurement error or non-finite width latches `failed = true` for the current
//!   epoch; subsequent calls in that epoch fail closed immediately without re-invoking the
//!   host callback.

use crate::layout_algorithm::{
    try_caret_xy, try_ellipsize, try_index_at, try_selection_rects, try_wrap_spans, try_wrap_words,
    LayoutError, Span, WrapWordsMode,
};
use std::collections::BTreeMap;

/// Maximum number of distinct substrings retained per cache instance.
pub const MAX_CACHE_ENTRIES: usize = 4096;

/// Maximum substring length (in code points) eligible for caching.
pub const MAX_CACHED_SUBSTRING: usize = 4096;

/// Complete font/style/size/scale/shaping/text/width epoch qualifying cached metrics.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextMetricEpoch {
    pub font_instance: u64,
    pub font_revision: u64,
    pub size_bits: u64,
    pub dpi_scale_bits: u64,
    pub style_revision: u64,
    pub shaping_epoch: u64,
    pub text_revision: u64,
    pub wrap_width_bits: u64,
}

impl TextMetricEpoch {
    /// Validate and canonicalize an epoch. Rejects zero identity/revision fields and
    /// non-finite or non-positive font size / DPI scale.
    pub fn canonicalize(self) -> Option<Self> {
        if self.font_instance == 0
            || self.font_revision == 0
            || self.style_revision == 0
            || self.shaping_epoch == 0
            || self.text_revision == 0
        {
            return None;
        }
        let size = f64::from_bits(self.size_bits);
        if !size.is_finite() || size <= 0.0 {
            return None;
        }
        let dpi_scale = f64::from_bits(self.dpi_scale_bits);
        if !dpi_scale.is_finite() || dpi_scale <= 0.0 {
            return None;
        }
        let wrap_width = f64::from_bits(self.wrap_width_bits);
        let wrap_width_bits = if wrap_width.is_nan() {
            f64::NAN.to_bits()
        } else if wrap_width == 0.0 {
            0.0f64.to_bits()
        } else {
            wrap_width.to_bits()
        };
        Some(Self {
            font_instance: self.font_instance,
            font_revision: self.font_revision,
            size_bits: size.to_bits(),
            dpi_scale_bits: dpi_scale.to_bits(),
            style_revision: self.style_revision,
            shaping_epoch: self.shaping_epoch,
            text_revision: self.text_revision,
            wrap_width_bits,
        })
    }
}

/// Observable cache and callback counters for qualification and redraw profiling.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextMetricStats {
    pub cached_entries: u64,
    pub callback_count: u64,
    pub cache_hits: u64,
    pub epoch_resets: u64,
    pub stale_rejections: u64,
    pub failed: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextMetricError {
    InvalidEpoch,
    StaleEpoch,
    MetricFailed,
    Layout(LayoutError),
}

/// Exact-substring metric cache bound to a single active `TextMetricEpoch`.
pub struct TextMetricCache {
    epoch: TextMetricEpoch,
    values: BTreeMap<Vec<u32>, f64>,
    failed: bool,
    callback_count: u64,
    cache_hits: u64,
    epoch_resets: u64,
    stale_rejections: u64,
}

impl TextMetricCache {
    pub fn new(epoch: TextMetricEpoch) -> Result<Self, TextMetricError> {
        let canonical = epoch.canonicalize().ok_or(TextMetricError::InvalidEpoch)?;
        Ok(Self {
            epoch: canonical,
            values: BTreeMap::new(),
            failed: false,
            callback_count: 0,
            cache_hits: 0,
            epoch_resets: 0,
            stale_rejections: 0,
        })
    }

    pub fn stats(&self) -> TextMetricStats {
        TextMetricStats {
            cached_entries: self.values.len() as u64,
            callback_count: self.callback_count,
            cache_hits: self.cache_hits,
            epoch_resets: self.epoch_resets,
            stale_rejections: self.stale_rejections,
            failed: u64::from(self.failed),
        }
    }

    /// Explicitly advance or change the active epoch. Any component change clears all
    /// cached substring widths and resets the terminal failure latch.
    pub fn set_epoch(&mut self, epoch: TextMetricEpoch) -> Result<bool, TextMetricError> {
        let canonical = epoch.canonicalize().ok_or(TextMetricError::InvalidEpoch)?;
        if self.epoch != canonical {
            self.values.clear();
            self.failed = false;
            self.epoch = canonical;
            self.epoch_resets = self.epoch_resets.saturating_add(1);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Fail-closed epoch check before any layout query.
    fn verify_epoch(&mut self, expected: TextMetricEpoch) -> Result<(), TextMetricError> {
        let canonical = expected
            .canonicalize()
            .ok_or(TextMetricError::InvalidEpoch)?;
        if self.epoch != canonical {
            self.stale_rejections = self.stale_rejections.saturating_add(1);
            return Err(TextMetricError::StaleEpoch);
        }
        Ok(())
    }

    /// Measure an exact code-point substring under the active epoch.
    pub fn measure(
        &mut self,
        text: &[u32],
        mut provider: impl FnMut(&[u32]) -> Result<f64, ()>,
    ) -> Result<f64, LayoutError> {
        if self.failed {
            return Err(LayoutError::MetricFailed);
        }
        if let Some(&value) = self.values.get(text) {
            self.cache_hits = self.cache_hits.saturating_add(1);
            return Ok(value);
        }
        self.callback_count = self.callback_count.saturating_add(1);
        match provider(text) {
            Ok(value) if value.is_finite() => {
                if self.values.len() < MAX_CACHE_ENTRIES && text.len() <= MAX_CACHED_SUBSTRING {
                    self.values.insert(text.to_vec(), value);
                }
                Ok(value)
            }
            Ok(_) | Err(()) => {
                self.failed = true;
                Err(LayoutError::MetricFailed)
            }
        }
    }

    pub fn wrap_spans(
        &mut self,
        expected_epoch: TextMetricEpoch,
        text: &[u32],
        width: f64,
        mut provider: impl FnMut(&[u32]) -> Result<f64, ()>,
    ) -> Result<Vec<Span>, TextMetricError> {
        self.verify_epoch(expected_epoch)?;
        try_wrap_spans(text, width, &mut |s| self.measure(s, &mut provider)).map_err(map_layout_err)
    }

    pub fn caret_xy(
        &mut self,
        expected_epoch: TextMetricEpoch,
        spans: &[Span],
        text: &[u32],
        index: i64,
        mut provider: impl FnMut(&[u32]) -> Result<f64, ()>,
    ) -> Result<(f64, usize), TextMetricError> {
        self.verify_epoch(expected_epoch)?;
        try_caret_xy(spans, text, index, &mut |s| self.measure(s, &mut provider))
            .map_err(map_layout_err)
    }

    pub fn index_at(
        &mut self,
        expected_epoch: TextMetricEpoch,
        spans: &[Span],
        text: &[u32],
        x: f64,
        line: i64,
        mut provider: impl FnMut(&[u32]) -> Result<f64, ()>,
    ) -> Result<i64, TextMetricError> {
        self.verify_epoch(expected_epoch)?;
        try_index_at(spans, text, x, line, &mut |s| {
            self.measure(s, &mut provider)
        })
        .map_err(map_layout_err)
    }

    pub fn selection_rects(
        &mut self,
        expected_epoch: TextMetricEpoch,
        spans: &[Span],
        text: &[u32],
        sel: Option<(i64, i64)>,
        mut provider: impl FnMut(&[u32]) -> Result<f64, ()>,
    ) -> Result<Vec<(usize, f64, f64)>, TextMetricError> {
        self.verify_epoch(expected_epoch)?;
        try_selection_rects(spans, text, sel, &mut |s| self.measure(s, &mut provider))
            .map_err(map_layout_err)
    }

    pub fn ellipsize(
        &mut self,
        expected_epoch: TextMetricEpoch,
        text: &[u32],
        ellipsis: &[u32],
        width: f64,
        flags: u32,
        mut provider: impl FnMut(&[u32]) -> Result<f64, ()>,
    ) -> Result<(usize, bool), TextMetricError> {
        self.verify_epoch(expected_epoch)?;
        try_ellipsize(text, ellipsis, width, flags, &mut |s| {
            self.measure(s, &mut provider)
        })
        .map_err(map_layout_err)
    }

    pub fn wrap_words(
        &mut self,
        expected_epoch: TextMetricEpoch,
        text: &[u32],
        width: f64,
        mode: WrapWordsMode,
        mut provider: impl FnMut(&[u32]) -> Result<f64, ()>,
    ) -> Result<(Vec<u32>, Vec<Span>), TextMetricError> {
        self.verify_epoch(expected_epoch)?;
        try_wrap_words(text, width, mode, &mut |s| self.measure(s, &mut provider))
            .map_err(map_layout_err)
    }
}

fn map_layout_err(err: LayoutError) -> TextMetricError {
    match err {
        LayoutError::MetricFailed => TextMetricError::MetricFailed,
        other => TextMetricError::Layout(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout_algorithm::{caret_xy, index_at, selection_rects, wrap_spans};

    fn base_epoch(width: f64) -> TextMetricEpoch {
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

    /// Non-additive shaped metric:
    /// - kerns "AV" by -9.0
    /// - ligates "fi" by -6.5
    /// - handles non-ASCII / SMP code points with distinct widths
    fn shaped_width(text: &[u32]) -> f64 {
        let mut total = 0.0;
        for &cp in text {
            total += if cp > 0xFFFF {
                18.0
            } else if cp > 0x7F {
                12.5
            } else {
                10.0
            };
        }
        let av_pairs = text.windows(2).filter(|w| *w == [65, 86]).count() as f64;
        let fi_pairs = text.windows(2).filter(|w| *w == [102, 105]).count() as f64;
        total - av_pairs * 9.0 - fi_pairs * 6.5
    }

    fn cps(s: &str) -> Vec<u32> {
        s.chars().map(u32::from).collect()
    }

    #[test]
    fn non_additive_widths_match_unwrapped_reference_and_cache_reduces_callbacks() {
        let text = cps("AV fi\n\nAVVV fi\u{1F600} AV");
        // Verify non-additivity directly.
        assert_ne!(
            shaped_width(&cps("AV")),
            shaped_width(&cps("A")) + shaped_width(&cps("V"))
        );
        assert_ne!(
            shaped_width(&cps("fi")),
            shaped_width(&cps("f")) + shaped_width(&cps("i"))
        );

        for width in [0.0f64, 11.0, 45.0, 120.0, -1.0, f64::NAN] {
            let epoch = base_epoch(width);
            let mut cache = TextMetricCache::new(epoch).unwrap();
            let expected = wrap_spans(&text, width, &mut shaped_width);
            let actual = cache.wrap_spans(epoch, &text, width, |s| Ok(shaped_width(s)));
            match expected {
                Ok(exp_spans) => {
                    let act_spans = actual.unwrap();
                    assert_eq!(act_spans, exp_spans);
                    let callbacks_after_first = cache.stats().callback_count;
                    assert!(callbacks_after_first > 0);

                    // Second wrap in the same epoch must invoke 0 host callbacks.
                    let second = cache
                        .wrap_spans(epoch, &text, width, |_| {
                            panic!("cached redraw must not invoke callback")
                        })
                        .unwrap();
                    assert_eq!(second, exp_spans);
                    assert_eq!(cache.stats().callback_count, callbacks_after_first);
                    assert!(cache.stats().cache_hits > 0);

                    for index in 0..=text.len() {
                        assert_eq!(
                            cache
                                .caret_xy(epoch, &act_spans, &text, index as i64, |s| Ok(
                                    shaped_width(s)
                                ))
                                .unwrap(),
                            caret_xy(&exp_spans, &text, index as i64, &mut shaped_width).unwrap()
                        );
                    }
                    for line in 0..act_spans.len() {
                        for x in [0.0, 5.0, 11.0, 25.0, 100.0, f64::NAN] {
                            assert_eq!(
                                cache
                                    .index_at(epoch, &act_spans, &text, x, line as i64, |s| Ok(
                                        shaped_width(s)
                                    ))
                                    .unwrap(),
                                index_at(&exp_spans, &text, x, line as i64, &mut shaped_width)
                                    .unwrap()
                            );
                        }
                    }
                    assert_eq!(
                        cache
                            .selection_rects(
                                epoch,
                                &act_spans,
                                &text,
                                Some((1, text.len() as i64)),
                                |s| Ok(shaped_width(s)),
                            )
                            .unwrap(),
                        selection_rects(
                            &exp_spans,
                            &text,
                            Some((1, text.len() as i64)),
                            &mut shaped_width,
                        )
                        .unwrap()
                    );
                }
                Err(err) => {
                    assert_eq!(actual, Err(TextMetricError::Layout(err)));
                }
            }
        }
    }

    #[test]
    fn every_epoch_component_invalidates_and_stale_epoch_fails_closed() {
        let mut e = base_epoch(45.0);
        let mut cache = TextMetricCache::new(e).unwrap();
        let text = cps("AV fi");

        for component in 0..8 {
            let spans = cache
                .wrap_spans(e, &text, 45.0, |s| Ok(shaped_width(s)))
                .unwrap();
            assert!(!spans.is_empty());
            assert!(cache.stats().cached_entries > 0);

            let mut next = e;
            match component {
                0 => next.font_instance += 1,
                1 => next.font_revision += 1,
                2 => next.size_bits = (f64::from_bits(next.size_bits) + 1.0).to_bits(),
                3 => next.dpi_scale_bits = (f64::from_bits(next.dpi_scale_bits) + 0.25).to_bits(),
                4 => next.style_revision += 1,
                5 => next.shaping_epoch += 1,
                6 => next.text_revision += 1,
                _ => next.wrap_width_bits = (f64::from_bits(next.wrap_width_bits) + 5.0).to_bits(),
            }

            // Calling with the new epoch before set_epoch MUST fail closed (no callback, no stale hit).
            let before_cb = cache.stats().callback_count;
            assert_eq!(
                cache.wrap_spans(next, &text, 45.0, |_| panic!("must fail closed")),
                Err(TextMetricError::StaleEpoch)
            );
            assert_eq!(cache.stats().callback_count, before_cb);
            assert_eq!(cache.stats().stale_rejections, (component + 1) as u64);

            // Explicit set_epoch clears cache and increments epoch_resets.
            assert_eq!(cache.set_epoch(next), Ok(true));
            assert_eq!(cache.stats().cached_entries, 0);
            assert_eq!(cache.stats().epoch_resets, (component + 1) as u64);
            e = next;
        }
    }

    #[test]
    fn metric_failure_latches_and_preserves_exact_call_ordering() {
        let epoch = base_epoch(25.0);
        let mut cache = TextMetricCache::new(epoch).unwrap();
        let text = cps("alpha beta gamma");
        let mut seen = Vec::new();
        let err = cache.wrap_spans(epoch, &text, 25.0, |s| {
            seen.push(s.to_vec());
            if seen.len() == 2 {
                Err(())
            } else {
                Ok(shaped_width(s))
            }
        });
        assert_eq!(err, Err(TextMetricError::MetricFailed));
        assert_eq!(seen.len(), 2);
        assert_eq!(cache.stats().failed, 1);
        assert_eq!(cache.stats().callback_count, 2);

        // Subsequent call in the same failed epoch does NOT invoke callback again.
        assert_eq!(
            cache.wrap_spans(epoch, &text, 25.0, |_| panic!("failed epoch")),
            Err(TextMetricError::MetricFailed)
        );
        assert_eq!(cache.stats().callback_count, 2);

        // Non-finite width also fails closed.
        let mut next = epoch;
        next.font_revision += 1;
        assert_eq!(cache.set_epoch(next), Ok(true));
        assert_eq!(cache.stats().failed, 0);
        assert_eq!(
            cache.wrap_spans(next, &text, 25.0, |_| Ok(f64::INFINITY)),
            Err(TextMetricError::MetricFailed)
        );
        assert_eq!(cache.stats().failed, 1);
    }

    #[test]
    fn rejects_invalid_epochs() {
        let valid = base_epoch(40.0);
        assert!(valid.canonicalize().is_some());
        let mut bad = valid;
        bad.font_instance = 0;
        assert_eq!(
            TextMetricCache::new(bad).err(),
            Some(TextMetricError::InvalidEpoch)
        );
        let mut bad = valid;
        bad.size_bits = 0.0f64.to_bits();
        assert_eq!(
            TextMetricCache::new(bad).err(),
            Some(TextMetricError::InvalidEpoch)
        );
        let mut bad = valid;
        bad.dpi_scale_bits = f64::NAN.to_bits();
        assert_eq!(
            TextMetricCache::new(bad).err(),
            Some(TextMetricError::InvalidEpoch)
        );
        let mut bad = valid;
        bad.shaping_epoch = 0;
        assert_eq!(
            TextMetricCache::new(bad).err(),
            Some(TextMetricError::InvalidEpoch)
        );
    }
}
