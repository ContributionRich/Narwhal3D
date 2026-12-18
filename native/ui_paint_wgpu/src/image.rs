//! RGBA8 images (rows top-down), PNG I/O and the comparison metrics used by the golden
//! test and the text-quality spike.

use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    /// Straight RGBA8, top row first.
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    pub fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        [
            self.pixels[i],
            self.pixels[i + 1],
            self.pixels[i + 2],
            self.pixels[i + 3],
        ]
    }

    /// Sub-image `x, y, w, h` (top-down).
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> RgbaImage {
        let mut pixels = Vec::with_capacity((w * h * 4) as usize);
        for row in y..y + h {
            let s = ((row * self.width + x) * 4) as usize;
            pixels.extend_from_slice(&self.pixels[s..s + (w * 4) as usize]);
        }
        RgbaImage {
            width: w,
            height: h,
            pixels,
        }
    }

    pub fn load_png(path: &Path) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let mut buf = vec![0; reader.output_buffer_size().ok_or("png too large")?];
        let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
        let data = &buf[..info.buffer_size()];
        let pixels = match info.color_type {
            png::ColorType::Rgba => data.to_vec(),
            png::ColorType::Rgb => data
                .chunks(3)
                .flat_map(|p| [p[0], p[1], p[2], 255])
                .collect(),
            png::ColorType::GrayscaleAlpha => data
                .chunks(2)
                .flat_map(|p| [p[0], p[0], p[0], p[1]])
                .collect(),
            png::ColorType::Grayscale => data.iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
            png::ColorType::Indexed => return Err("indexed png not expanded".into()),
        };
        Ok(Self {
            width: info.width,
            height: info.height,
            pixels,
        })
    }

    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer
            .write_image_data(&self.pixels)
            .map_err(|e| e.to_string())
    }

    fn luma(&self) -> Vec<f64> {
        self.pixels
            .chunks(4)
            .map(|p| 0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64)
            .collect()
    }
}

/// Per-pixel RGB difference statistics between two equally sized images.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Diff {
    /// Largest channel difference anywhere (0..255).
    pub max: u8,
    /// Mean absolute channel difference.
    pub mean: f64,
    /// Pixels whose largest channel difference exceeds the tolerance given to `diff`.
    pub over: usize,
    pub pixels: usize,
}

pub fn diff(a: &RgbaImage, b: &RgbaImage, tolerance: u8) -> Result<Diff, String> {
    if (a.width, a.height) != (b.width, b.height) {
        return Err(format!(
            "size mismatch {}x{} vs {}x{}",
            a.width, a.height, b.width, b.height
        ));
    }
    let (mut max, mut sum, mut over) = (0u8, 0u64, 0usize);
    for (p, q) in a.pixels.chunks(4).zip(b.pixels.chunks(4)) {
        let d = (0..3).map(|k| p[k].abs_diff(q[k])).max().unwrap_or(0);
        sum += (0..3).map(|k| p[k].abs_diff(q[k]) as u64).sum::<u64>();
        max = max.max(d);
        if d > tolerance {
            over += 1;
        }
    }
    let pixels = a.pixels.len() / 4;
    Ok(Diff {
        max,
        mean: sum as f64 / (pixels * 3).max(1) as f64,
        over,
        pixels,
    })
}

/// Mean SSIM of luma over 8x8 windows (stride 4), the usual constants for 8-bit data.
pub fn ssim(a: &RgbaImage, b: &RgbaImage) -> Result<f64, String> {
    if (a.width, a.height) != (b.width, b.height) {
        return Err("size mismatch".into());
    }
    let (la, lb) = (a.luma(), b.luma());
    let (w, h) = (a.width as usize, a.height as usize);
    let (c1, c2) = ((0.01f64 * 255.0).powi(2), (0.03f64 * 255.0).powi(2));
    let (mut total, mut n) = (0.0, 0usize);
    let win = 8usize.min(w).min(h);
    let mut y = 0;
    while y + win <= h {
        let mut x = 0;
        while x + win <= w {
            let (mut ma, mut mb) = (0.0, 0.0);
            for j in 0..win {
                for i in 0..win {
                    ma += la[(y + j) * w + x + i];
                    mb += lb[(y + j) * w + x + i];
                }
            }
            let k = (win * win) as f64;
            ma /= k;
            mb /= k;
            let (mut va, mut vb, mut cov) = (0.0, 0.0, 0.0);
            for j in 0..win {
                for i in 0..win {
                    let da = la[(y + j) * w + x + i] - ma;
                    let db = lb[(y + j) * w + x + i] - mb;
                    va += da * da;
                    vb += db * db;
                    cov += da * db;
                }
            }
            va /= k - 1.0;
            vb /= k - 1.0;
            cov /= k - 1.0;
            total += ((2.0 * ma * mb + c1) * (2.0 * cov + c2))
                / ((ma * ma + mb * mb + c1) * (va + vb + c2));
            n += 1;
            x += 4;
        }
        y += 4;
    }
    Ok(if n == 0 { 1.0 } else { total / n as f64 })
}

/// Bounding box (x0, y0, x1, y1 inclusive) of pixels differing from `background` by more
/// than `threshold` in any channel: the "ink" of text drawn on a flat background.
pub fn ink_box(img: &RgbaImage, background: [u8; 3], threshold: u8) -> Option<[u32; 4]> {
    let mut b: Option<[u32; 4]> = None;
    for y in 0..img.height {
        for x in 0..img.width {
            let p = img.at(x, y);
            if (0..3).any(|k| p[k].abs_diff(background[k]) > threshold) {
                b = Some(match b {
                    None => [x, y, x, y],
                    Some(r) => [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)],
                });
            }
        }
    }
    b
}

/// Total "ink" (sum over pixels of the largest channel distance from `background`, /255):
/// a stroke-weight measure, so a too-bold or too-light raster shows as a ratio != 1.
pub fn ink_mass(img: &RgbaImage, background: [u8; 3]) -> f64 {
    img.pixels
        .chunks(4)
        .map(|p| {
            (0..3)
                .map(|k| p[k].abs_diff(background[k]))
                .max()
                .unwrap_or(0) as f64
                / 255.0
        })
        .sum()
}
