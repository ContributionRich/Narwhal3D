// SPDX-License-Identifier: GPL-3.0-or-later
//! Heightfield (#1719, NEW in the native host): a grid of control points (or points) whose
//! heights are an image's sampled grey values times a height, exactly.
//!
//! OURS: grey is `(299 R + 587 G + 114 B) / 255000` from 8-bit channels, so black is 0 and
//! white 1 exactly; each sample takes the nearest pixel of an evenly spaced grid across the
//! whole image, the image's top row at the far (max y) side of the rectangle.

/// The grey value of the 8-bit RGBA pixel `px`.
pub fn grey(px: &[u8]) -> f64 {
    (299.0 * f64::from(px[0]) + 587.0 * f64::from(px[1]) + 114.0 * f64::from(px[2])) / 255000.0
}

/// The sampled points, `(i * nv + j)` with `i` along x and `j` along y: the rectangle from
/// `c1` to `c2` in the plane z = `c1[2]` (x and y of `c2`), heights `grey * height` above it.
#[allow(clippy::too_many_arguments)]
pub fn sample_grid(
    width: usize,
    height_px: usize,
    rgba: &[u8],
    nu: usize,
    nv: usize,
    c1: [f64; 3],
    c2: [f64; 3],
    height: f64,
) -> Result<Vec<[f64; 3]>, String> {
    if width == 0 || height_px == 0 || rgba.len() != width * height_px * 4 {
        return Err("the image has no pixels".into());
    }
    if nu < 2 || nv < 2 {
        return Err("SamplePoints must be at least 2 in each direction".into());
    }
    if !height.is_finite() {
        return Err("Height must be a number".into());
    }
    if c1[0] == c2[0] || c1[1] == c2[1] {
        return Err("the corners do not span a rectangle".into());
    }
    let at = |k: usize, n: usize, len: usize| -> usize {
        ((k as f64) * ((len - 1) as f64) / ((n - 1) as f64)).round() as usize
    };
    let mut out = Vec::with_capacity(nu * nv);
    for i in 0..nu {
        let x = c1[0] + (c2[0] - c1[0]) * i as f64 / (nu - 1) as f64;
        let col = at(i, nu, width);
        for j in 0..nv {
            let y = c1[1] + (c2[1] - c1[1]) * j as f64 / (nv - 1) as f64;
            let row = height_px - 1 - at(j, nv, height_px);
            let p = (row * width + col) * 4;
            out.push([x, y, c1[2] + grey(&rgba[p..p + 4]) * height]);
        }
    }
    Ok(out)
}

/// The pixel colour (r, g, b) at each sample of [`sample_grid`], in the same order: the
/// Heightfield mesh's vertex colours (MEASURED heightfield.htm "Create vertex colors (mesh
/// only)": the colour of the image at each sample).
pub fn sample_colors(
    width: usize,
    height_px: usize,
    rgba: &[u8],
    nu: usize,
    nv: usize,
) -> Vec<[u8; 3]> {
    let at = |k: usize, n: usize, len: usize| -> usize {
        ((k as f64) * ((len - 1) as f64) / ((n - 1) as f64)).round() as usize
    };
    let mut out = Vec::with_capacity(nu * nv);
    for i in 0..nu {
        let col = at(i, nu, width);
        for j in 0..nv {
            let row = height_px - 1 - at(j, nv, height_px);
            let p = (row * width + col) * 4;
            out.push([rgba[p], rgba[p + 1], rgba[p + 2]]);
        }
    }
    out
}

/// A clamped uniform knot vector (openNURBS form) on [0, 1] for `n` points of degree `p`.
pub fn clamped_knots(n: usize, p: usize) -> Vec<f64> {
    let spans = n - p;
    let mut k = vec![0.0; p];
    k.extend((1..spans).map(|i| i as f64 / spans as f64));
    k.extend(std::iter::repeat_n(1.0, p));
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The colours follow the samples: sample (i, j) takes the pixel the height came from
    /// (image rows top down, y up).
    #[test]
    fn sample_colors_follow_the_samples() {
        // 2 x 2: top-left red, top-right green, bottom-left blue, bottom-right white.
        let rgba = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let c = sample_colors(2, 2, &rgba, 2, 2);
        assert_eq!(
            c,
            vec![[0, 0, 255], [255, 0, 0], [255, 255, 255], [0, 255, 0]]
        );
    }

    /// A 4 x 4 black and white checker: every height is 0 or Height exactly.
    #[test]
    fn checker_heights_are_exact() {
        let mut rgba = Vec::new();
        for r in 0..4 {
            for c in 0..4 {
                let v = if (r + c) % 2 == 0 { 255 } else { 0 };
                rgba.extend([v, v, v, 255]);
            }
        }
        let pts = sample_grid(4, 4, &rgba, 4, 4, [0.0; 3], [3.0, 3.0, 0.0], 2.5).unwrap();
        for i in 0..4 {
            for j in 0..4 {
                let p = pts[i * 4 + j];
                // Image row 3 - j, column i.
                let white = ((3 - j) + i) % 2 == 0;
                assert_eq!(p[2], if white { 2.5 } else { 0.0 }, "{i} {j}");
                assert_eq!((p[0], p[1]), (i as f64, j as f64));
            }
        }
        assert!(sample_grid(4, 4, &rgba, 1, 4, [0.0; 3], [3.0, 3.0, 0.0], 1.0).is_err());
        assert_eq!(clamped_knots(4, 3), vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
        assert_eq!(clamped_knots(5, 3), vec![0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0]);
    }
}
