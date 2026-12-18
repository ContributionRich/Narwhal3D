//! Portable-math overrides for frozen original captures.
//!
//! The captures under `fixtures/` and `data/` were recorded from the original
//! implementation, whose transcendental functions came from the platform C
//! library. The crate now evaluates them through `detmath` (correctly rounded,
//! identical on every platform), so the few rows whose last bits moved are
//! replaced by the lines of a `*.portable` file. Each override line has the same
//! key fields as exactly one original row (or its byte-identical duplicates) and
//! must differ from it. See `fixtures/PORTABLE_MATH.md` for the evidence.

/// The original's lines with every override applied, comment lines kept.
#[allow(dead_code)]
pub fn apply(original: &'static str, overrides: &'static str, sep: char) -> Vec<&'static str> {
    apply_keyed(original, overrides, sep, 1)
}

/// [`apply`] with rows keyed by their first `key_fields` fields.
#[allow(dead_code)]
pub fn apply_keyed(
    original: &'static str,
    overrides: &'static str,
    sep: char,
    key_fields: usize,
) -> Vec<&'static str> {
    let cols: Vec<usize> = (0..key_fields).collect();
    apply_cols(original, overrides, sep, &cols)
}

/// [`apply`] with rows keyed by the fields at `cols`.
#[allow(dead_code)]
pub fn apply_cols(
    original: &'static str,
    overrides: &'static str,
    sep: char,
    cols: &[usize],
) -> Vec<&'static str> {
    let key = |line: &'static str| {
        let f: Vec<&str> = line.split(sep).collect();
        cols.iter().map(|&c| f.get(c).copied()).collect::<Vec<_>>()
    };
    let mut lines: Vec<&'static str> = original.lines().collect();
    let mut used = 0;
    for new in overrides
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let k = key(new);
        let hits: Vec<usize> = (0..lines.len())
            .filter(|&i| !lines[i].starts_with('#') && key(lines[i]) == k)
            .collect();
        // A key may repeat only on byte-identical duplicate rows.
        assert!(
            !hits.is_empty() && hits.iter().all(|&i| lines[i] == lines[hits[0]]),
            "override key {k:?} must match exactly one original row"
        );
        assert_ne!(lines[hits[0]], new, "vacuous portable override {k:?}");
        for i in hits {
            lines[i] = new;
        }
        used += 1;
    }
    assert!(used > 0, "empty portable override file");
    lines
}
