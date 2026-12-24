//! Pure assertion helpers for the native GUI gate (no X connection, unit-tested).
//!
//! Pixels are RGB, 3 bytes each, row-major. A golden is an RGB PNG of a region.

use std::path::Path;

/// `RRGGBB` (optionally `#RRGGBB`) to bytes.
pub fn parse_hex(s: &str) -> Result<[u8; 3], String> {
    let h = s.strip_prefix('#').unwrap_or(s);
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("bad colour {s} (want RRGGBB)"));
    }
    let v = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap();
    Ok([v(0), v(2), v(4)])
}

/// Every channel within `tol` of `want`.
pub fn near(px: &[u8], want: [u8; 3], tol: u8) -> bool {
    px.len() >= 3 && (0..3).all(|i| px[i].abs_diff(want[i]) <= tol)
}

/// Fraction (0..=1) of pixels in `rgb` within `tol` of `want`.
pub fn colour_fraction(rgb: &[u8], want: [u8; 3], tol: u8) -> f64 {
    let n = rgb.len() / 3;
    if n == 0 {
        return 0.0;
    }
    let hits = rgb.chunks_exact(3).filter(|p| near(p, want, tol)).count();
    hits as f64 / n as f64
}

/// Pixels whose largest channel difference exceeds `fuzz`, out of the total.
/// Different sizes are a hard mismatch (every pixel differs).
pub fn diff_count(a: &[u8], b: &[u8], fuzz: u8) -> (usize, usize) {
    let total = a.len().max(b.len()) / 3;
    if a.len() != b.len() {
        return (total, total);
    }
    let bad = a
        .chunks_exact(3)
        .zip(b.chunks_exact(3))
        .filter(|(p, q)| (0..3).any(|i| p[i].abs_diff(q[i]) > fuzz))
        .count();
    (bad, total)
}

/// Outcome of comparing a region with its golden.
#[derive(Debug, PartialEq)]
pub enum Golden {
    Match { bad: usize, total: usize },
    Mismatch { bad: usize, total: usize },
}

/// A region matches when at most `max_frac` of its pixels differ by more than `fuzz`.
pub fn compare(actual: &[u8], golden: &[u8], fuzz: u8, max_frac: f64) -> Golden {
    let (bad, total) = diff_count(actual, golden, fuzz);
    if actual.len() == golden.len() && total > 0 && bad as f64 <= max_frac * total as f64 {
        Golden::Match { bad, total }
    } else {
        Golden::Mismatch { bad, total }
    }
}

pub fn read_png_rgb(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(f));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; r.output_buffer_size()];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(info.buffer_size());
    let rgb = match info.color_type {
        png::ColorType::Rgb => buf,
        png::ColorType::Rgba => buf
            .chunks_exact(4)
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect(),
        other => return Err(format!("{}: unsupported PNG {other:?}", path.display())),
    };
    Ok((info.width, info.height, rgb))
}

pub fn write_png_rgb(path: &Path, w: u32, h: u32, rgb: &[u8]) -> Result<(), String> {
    let f = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(|e| e.to_string())?;
    wr.write_image_data(rgb).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(n: usize, c: [u8; 3]) -> Vec<u8> {
        (0..n).flat_map(|_| c).collect()
    }

    #[test]
    fn hex_parses_and_rejects() {
        assert_eq!(parse_hex("d8c27d").unwrap(), [0xd8, 0xc2, 0x7d]);
        assert_eq!(parse_hex("#FFFFFF").unwrap(), [255, 255, 255]);
        for bad in ["fff", "gg0000", "1234567", ""] {
            assert!(parse_hex(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn near_is_per_channel_and_inclusive() {
        assert!(near(&[100, 100, 100], [110, 90, 100], 10));
        assert!(!near(&[100, 100, 100], [111, 100, 100], 10));
        assert!(!near(&[100, 100, 100], [100, 100, 89], 10));
    }

    #[test]
    fn colour_fraction_counts_only_matching_pixels() {
        let mut rgb = solid(3, [0, 0, 0]);
        rgb.extend(solid(1, [216, 194, 125]));
        assert_eq!(colour_fraction(&rgb, [216, 194, 125], 8), 0.25);
        assert_eq!(colour_fraction(&[], [0, 0, 0], 0), 0.0);
    }

    #[test]
    fn golden_compare_respects_fuzz_fraction_and_size() {
        let g = solid(100, [50, 50, 50]);
        // Within fuzz everywhere: match with no bad pixels.
        assert_eq!(
            compare(&solid(100, [56, 50, 44]), &g, 6, 0.0),
            Golden::Match { bad: 0, total: 100 }
        );
        // Two pixels past fuzz: allowed at 2%, refused at 1%.
        let mut a = g.clone();
        a[0] = 200;
        a[4] = 0;
        assert_eq!(
            compare(&a, &g, 6, 0.02),
            Golden::Match { bad: 2, total: 100 }
        );
        assert_eq!(
            compare(&a, &g, 6, 0.01),
            Golden::Mismatch { bad: 2, total: 100 }
        );
        // A different size never matches, whatever the tolerance.
        assert!(matches!(
            compare(&solid(99, [50, 50, 50]), &g, 255, 1.0),
            Golden::Mismatch { .. }
        ));
        // An empty region is not evidence.
        assert!(matches!(compare(&[], &[], 0, 1.0), Golden::Mismatch { .. }));
    }

    #[test]
    fn png_round_trip_is_exact() {
        let dir = std::env::temp_dir().join(format!("mouse-qa-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("g.png");
        let rgb: Vec<u8> = (0..4 * 3 * 3).map(|i| (i * 7) as u8).collect();
        write_png_rgb(&p, 4, 3, &rgb).unwrap();
        assert_eq!(read_png_rgb(&p).unwrap(), (4, 3, rgb));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
