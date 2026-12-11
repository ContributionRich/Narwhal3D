//! Display-only analytic CPlane grid parameters, coverage, density fade, and ink math (#477).
//!
//! MEASURED from `grid.grid_segments`:
//! - `n = max(1, int(line_count))`
//! - `half_extent = n * spacing`
//! - `major_interval = max(1, int(major_every))`
//! - Only positive half-axes are colored.
//!
//! OURS:
//! - One-pixel strokes with box-integrated coverage.
//! - Smooth density fade: `1.0` at `>= 4` pixels per period (`footprint / period <= 0.25`),
//!   `0.0` at `<= 2` pixels per period (`footprint / period >= 0.5`), strictly monotone in between.
//! - Minor and major lattices fade independently, per plane direction.
//! - Finite bounds clip at the exact legacy extent `n * spacing`.

/// CPlane grid display settings matching `narwhal3d.grid.GridSettings`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridSettings {
    pub spacing: f64,
    pub line_count: i64,
    pub major_every: i64,
    pub show_grid: bool,
    pub show_axes: bool,
}

impl Default for GridSettings {
    fn default() -> Self {
        Self {
            spacing: 1.0,
            line_count: 200,
            major_every: 10,
            show_grid: true,
            show_axes: true,
        }
    }
}

/// Shader uniform parameters `(spacing, clamped_count, clamped_major_every, line_width)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridParams {
    pub spacing: f64,
    pub line_count: f64,
    pub major_every: f64,
    pub line_width: f64,
}

/// Validation errors returned by [`grid_parameters`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridParamError {
    /// `line_width` was non-finite or `<= 0.0`.
    InvalidLineWidth,
    /// Grid dimensions exceeded the supported GPU float range `1e-30 ..= 1e30`.
    DimensionsOutOfRange,
}

/// Blend mode for analytic grid ink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridBlend {
    Multiply,
    Additive,
}

/// Compute shader `gridParams` uniform tuple, or `Ok(None)` for hidden / non-positive /
/// non-finite spacing (matching `grid.py`).
///
/// Refuses non-finite / non-positive `line_width` or GPU-unrepresentable dimensions.
pub fn grid_parameters(
    settings: GridSettings,
    line_width: f64,
) -> Result<Option<GridParams>, GridParamError> {
    if !settings.show_grid && !settings.show_axes {
        return Ok(None);
    }
    let step = settings.spacing;
    if !step.is_finite() || step <= 0.0 {
        return Ok(None);
    }
    let n = settings.line_count.max(1) as f64;
    let every = settings.major_every.max(1) as f64;
    if !line_width.is_finite() || line_width <= 0.0 {
        return Err(GridParamError::InvalidLineWidth);
    }
    let extent = step * n;
    if !extent.is_finite()
        || !(1e-30..=1e30).contains(&step)
        || !(step..=1e30).contains(&extent)
        || every > 1e30
    {
        return Err(GridParamError::DimensionsOutOfRange);
    }
    Ok(Some(GridParams {
        spacing: step,
        line_count: n,
        major_every: every,
        line_width,
    }))
}

/// Box-filtered coverage of the interval `[lo, hi]` centered at `center` with pixel `footprint`.
pub fn interval_coverage(center: f64, footprint: f64, lo: f64, hi: f64) -> f64 {
    let footprint = footprint.abs().max(1e-8);
    let a = (center - 0.5 * footprint).max(lo);
    let b = (center + 0.5 * footprint).min(hi);
    ((b - a) / footprint).clamp(0.0, 1.0)
}

/// Smooth density fade (OURS): `1.0` at `>= 4` px per period (`footprint/period <= 0.25`),
/// `0.0` at `<= 2` px per period (`footprint/period >= 0.5`), strictly monotone in between.
pub fn density_fade(footprint: f64, period: f64) -> f64 {
    let min_px_full = 4.0;
    let max_px_zero = 2.0;
    let lo = 1.0 / min_px_full;
    let hi = 1.0 / max_px_zero;
    let t = ((footprint.abs() / period - lo) / (hi - lo)).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

#[inline]
fn pulse_integral(value: f64, period: f64, half_width: f64) -> f64 {
    let cell = (value / period + 0.5).floor();
    cell * (2.0 * half_width) + (value - cell * period + half_width).clamp(0.0, 2.0 * half_width)
}

/// Box-integrated finite periodic strokes, excluding the zero stroke.
pub fn lattice_coverage(
    x: f64,
    footprint: f64,
    half_width: f64,
    period: f64,
    last_line: f64,
) -> f64 {
    let footprint = footprint.abs().max(1e-8);
    let lo = (x - 0.5 * footprint).max(-last_line - half_width);
    let hi = (x + 0.5 * footprint).min(last_line + half_width);
    let covered = (pulse_integral(hi, period, half_width) - pulse_integral(lo, period, half_width))
        .max(0.0)
        / footprint;
    let zero = interval_coverage(x, footprint, -half_width, half_width);
    (covered - zero).clamp(0.0, 1.0)
}

/// CPU reference: `(minor, major, xaxis, yaxis)` coverage in world plane units.
///
/// Derivatives are analytic screen-space UV derivatives, not camera distance.
pub fn reference_coverage(
    uv: [f64; 2],
    duv_dx: [f64; 2],
    duv_dy: [f64; 2],
    settings: GridSettings,
    line_width: f64,
) -> Result<[f64; 4], GridParamError> {
    let Some(params) = grid_parameters(settings, line_width)? else {
        return Ok([0.0; 4]);
    };
    let step = params.spacing;
    let n = params.line_count;
    let every = params.major_every;
    let width = params.line_width;
    if uv[0].abs() > step * n || uv[1].abs() > step * n {
        return Ok([0.0; 4]);
    }
    let q = [uv[0] / step, uv[1] / step];
    let footprint = [
        ((duv_dx[0].abs() + duv_dy[0].abs()) / step).max(1e-8),
        ((duv_dx[1].abs() + duv_dy[1].abs()) / step).max(1e-8),
    ];
    let pixel = [
        (duv_dx[0].hypot(duv_dy[0]) / step).max(1e-8),
        (duv_dx[1].hypot(duv_dy[1]) / step).max(1e-8),
    ];
    let mut minor = [0.0; 2];
    let mut major = [0.0; 2];
    let last = (n / every).floor() * every;
    for i in 0..2 {
        let half = (0.5 * width * pixel[i]).min(0.25);
        let all_lines = lattice_coverage(q[i], footprint[i], half, 1.0, n);
        let excluded = lattice_coverage(q[i], footprint[i], half, every, last);
        let major_half = (0.5 * width * pixel[i]).min(0.25 * every);
        let majors = lattice_coverage(q[i], footprint[i], major_half, every, last);
        minor[i] = (all_lines - excluded).max(0.0) * density_fade(footprint[i], 1.0);
        major[i] = majors * density_fade(footprint[i], every);
    }
    let u_line = interval_coverage(
        q[0],
        footprint[0],
        -0.5 * width * pixel[0],
        0.5 * width * pixel[0],
    );
    let v_line = interval_coverage(
        q[1],
        footprint[1],
        -0.5 * width * pixel[1],
        0.5 * width * pixel[1],
    );
    let pos_u = interval_coverage(q[0], footprint[0], 0.0, n);
    let pos_v = interval_coverage(q[1], footprint[1], 0.0, n);
    let neg_u = interval_coverage(q[0], footprint[0], -n, 0.0);
    let neg_v = interval_coverage(q[1], footprint[1], -n, 0.0);
    let origin = 1.0
        - (1.0 - v_line * (neg_u + if settings.show_axes { 0.0 } else { pos_u }))
            * (1.0 - u_line * (neg_v + if settings.show_axes { 0.0 } else { pos_v }));
    Ok([
        if settings.show_grid {
            1.0 - (1.0 - minor[0]) * (1.0 - minor[1])
        } else {
            0.0
        },
        if settings.show_grid {
            1.0 - (1.0 - major[0]) * (1.0 - major[1]) * (1.0 - origin)
        } else {
            0.0
        },
        if settings.show_axes {
            v_line * pos_u
        } else {
            0.0
        },
        if settings.show_axes {
            u_line * pos_v
        } else {
            0.0
        },
    ])
}

fn rgb01(color: [f64; 3]) -> Result<[f64; 3], &'static str> {
    let mut out = [0.0; 3];
    for i in 0..3 {
        let c = color[i] / 255.0;
        if !c.is_finite() || !(0.0..=1.0).contains(&c) {
            return Err("grid colors must be sRGB byte triples in 0..255");
        }
        out[i] = c;
    }
    Ok(out)
}

#[inline]
fn target_channel(c: f64, srgb_target: bool) -> f64 {
    if !srgb_target {
        return c;
    }
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// RGB shader output reference; sRGB byte inputs (`0..=255`), RGB coverage, opaque alpha.
pub fn reference_ink(
    line: [f64; 3],
    background: [f64; 3],
    coverage: f64,
    blend: GridBlend,
    srgb_target: bool,
) -> Result<[f64; 3], &'static str> {
    let fg = rgb01(line)?.map(|c| target_channel(c, srgb_target));
    let bg = rgb01(background)?.map(|c| target_channel(c, srgb_target));
    let mut out = [0.0; 3];
    match blend {
        GridBlend::Multiply => {
            for i in 0..3 {
                out[i] = 1.0 + coverage * ((fg[i] / bg[i].max(1e-20)).min(1.0) - 1.0);
            }
        }
        GridBlend::Additive => {
            for i in 0..3 {
                out[i] = coverage * (fg[i] - bg[i]).max(0.0);
            }
        }
    }
    Ok(out)
}
