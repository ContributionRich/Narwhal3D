// SPDX-License-Identifier: GPL-3.0-or-later
//! A single-stroke font for annotation text drawn in its own plane (viewport line work
//! only; the document keeps the text itself).
//!
//! OURS: the glyph shapes, a 4 x 6 grid per capital with a 5-unit advance, lowercase
//! drawn as capitals at 3/4 height, and a box for characters the font does not hold.

type P3 = [f64; 3];

/// Strokes on the 4 x 6 grid: polylines separated by ';', each point two digits (x, y).
fn glyph(c: char) -> &'static str {
    match c.to_ascii_uppercase() {
        '0' | 'O' => "103041453616050110",
        '1' => "152620;1030",
        '2' => "05163645440040",
        '3' => "0516364544334241301001;3313",
        '4' => "30360242",
        '5' => "4606033342413000",
        '6' => "4536160501103041423303",
        '7' => "064610",
        '8' => "13040516364544331302011030414233",
        '9' => "0110304145361605041343",
        'A' => "002640;1333",
        'B' => "00063645443303;3342413000",
        'C' => "4536160501103041",
        'D' => "00062644422000",
        'E' => "46060040;0333",
        'F' => "460600;0333",
        'G' => "45361605011030414323",
        'H' => "0006;4046;0343",
        'I' => "1636;2620;1030",
        'J' => "4641301001",
        'K' => "0006;4602;1340",
        'L' => "060040",
        'M' => "0006244640",
        'N' => "00064046",
        'P' => "00063645443303",
        'Q' => "103041453616050110;2240",
        'R' => "00063645443303;2340",
        'S' => "453616050413334241301001",
        'T' => "0646;2620",
        'U' => "060110304146",
        'V' => "062046",
        'W' => "0610233046",
        'X' => "0046;0640",
        'Y' => "0623;4623;2320",
        'Z' => "06460040",
        '.' => "2021",
        ',' => "2110",
        '-' => "1333",
        '+' => "1333;2224",
        '=' => "1232;1434",
        ':' => "2122;2425",
        '/' => "0046",
        '(' => "36252130",
        ')' => "16252110",
        '<' => "450341",
        '>' => "054301",
        '%' => "0046;0616;3040",
        '\'' => "2624",
        '"' => "1614;3634",
        '?' => "05163645442322;2021",
        '!' => "2622;2021",
        '_' => "0040",
        '#' => "1016;3036;0242;0444",
        '*' => "2224;1333",
        '\u{b0}' => "2635241526",
        ' ' => "",
        _ => "0006464000",
    }
}

const ADVANCE: f64 = 5.0;
const CAP: f64 = 6.0;
/// Baseline-to-baseline distance in text heights. OURS.
pub const LINE_SPACING: f64 = 1.6;

/// The width of `line` at text height `h`.
pub fn width(line: &str, h: f64) -> f64 {
    let n = line.chars().count() as f64;
    (n * ADVANCE - 1.0).max(0.0) * h / CAP
}

/// `text` as polylines in the plane spanned by unit vectors `x` (reading direction) and
/// `y` (up), capitals `h` tall, the first line's baseline starting at `at`; further
/// lines go down by [`LINE_SPACING`].
pub fn strokes(text: &str, at: P3, x: P3, y: P3, h: f64) -> Vec<Vec<P3>> {
    let s = h / CAP;
    let mut out = Vec::new();
    for (row, line) in text.lines().enumerate() {
        let base = -(row as f64) * LINE_SPACING * h;
        for (col, c) in line.chars().enumerate() {
            let k = if c.is_ascii_lowercase() { 0.75 } else { 1.0 };
            let left = col as f64 * ADVANCE;
            for poly in glyph(c).split(';').filter(|p| !p.is_empty()) {
                let d: Vec<f64> = poly
                    .bytes()
                    .map(|b| f64::from(b - b'0'))
                    .collect::<Vec<_>>();
                let pts: Vec<P3> = d
                    .chunks(2)
                    .map(|q| {
                        let (u, v) = ((left + q[0] * k) * s, base + q[1] * k * s);
                        [0, 1, 2].map(|i| at[i] + x[i] * u + y[i] * v)
                    })
                    .collect();
                out.push(pts);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glyph_parses_on_its_grid() {
        for c in (32u8..127).map(char::from).chain(['\u{b0}']) {
            for p in glyph(c).split(';').filter(|p| !p.is_empty()) {
                assert!(p.len() % 2 == 0 && p.len() >= 4, "{c:?}: {p}");
                let ok = p.bytes().enumerate().all(|(i, b)| {
                    let v = b.wrapping_sub(b'0');
                    if i % 2 == 0 {
                        v <= 4
                    } else {
                        v <= 6
                    }
                });
                assert!(ok, "{c:?}: {p}");
            }
        }
    }

    /// Text lies in its plane, `h` tall, running along `x`.
    #[test]
    fn text_is_scaled_and_rotated_into_its_plane() {
        let (x, y) = ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        let s = strokes("T", [5.0, 0.0, 0.0], x, y, 3.0);
        // The T's bar: from (0,6) to (4,6) on the grid.
        assert_eq!(s[0], vec![[5.0, 0.0, 3.0], [5.0, 2.0, 3.0]]);
        assert!(s.iter().flatten().all(|p| p[0] == 5.0));
        assert!((width("TT", 3.0) - 4.5).abs() < 1e-12);
    }
}
