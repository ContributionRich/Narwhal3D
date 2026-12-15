use crate::grid_render::{
    density_fade, grid_parameters, interval_coverage, lattice_coverage, reference_coverage,
    reference_ink, GridBlend, GridParamError, GridParams, GridSettings,
};
use crate::grid_render_ffi::{
    narwhal_ui_grid_render_abi, narwhal_ui_grid_render_parameters, NarwhalGridRenderInput,
    NarwhalGridRenderParams, FLAG_SHOW_AXES, FLAG_SHOW_GRID, STATUS_ERR_ARG, STATUS_ERR_LINE_WIDTH,
    STATUS_ERR_RANGE, STATUS_OK,
};
use std::mem::{size_of, MaybeUninit};

fn assert_close(actual: f64, expected: f64, tol: f64, ctx: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{ctx}: actual={actual:?} expected={expected:?} diff={}",
        (actual - expected).abs()
    );
}

fn overlap_independent(center: f64, footprint: f64, lo: f64, hi: f64) -> f64 {
    ((center + 0.5 * footprint).min(hi) - (center - 0.5 * footprint).max(lo)).max(0.0) / footprint
}

fn enumerated_lattice(x: f64, footprint: f64, half: f64, period: f64, last: f64) -> f64 {
    let count = (last / period).round() as i64;
    let mut sum = 0.0;
    for i in -count..=count {
        if i == 0 {
            continue;
        }
        let c = (i as f64) * period;
        sum += overlap_independent(x, footprint, c - half, c + half);
    }
    sum
}

/// Deterministic LCG PRNG for finite-integral stripe comparison (no external crate needed).
struct Lcg(u64);
impl Lcg {
    fn next_f64(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }
    fn uniform(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }
}

#[test]
fn measured_grid_segments_facts_clamping_and_extent() {
    for count in [-3_i64, 0, 1, 7, 23] {
        for every in [-2_i64, 0, 1, 5, 50] {
            let settings = GridSettings {
                spacing: 2.5,
                line_count: count,
                major_every: every,
                show_grid: true,
                show_axes: true,
            };
            let params = grid_parameters(settings, 1.0).unwrap().unwrap();
            let n = count.max(1);
            let m = every.max(1);
            let expected_extent = (n as f64) * 2.5;
            assert_eq!(params.spacing, 2.5);
            assert_eq!(params.line_count, n as f64);
            assert_eq!(params.major_every, m as f64);
            assert_eq!(params.spacing * params.line_count, expected_extent);

            for i in -n..=n {
                if i == 0 {
                    continue;
                }
                let cov = reference_coverage(
                    [(i as f64) * 2.5, 0.37 * 2.5],
                    [0.025, 0.0],
                    [0.0, 0.025],
                    settings,
                    1.0,
                )
                .unwrap();
                let is_major = i % m == 0;
                assert_close(cov[usize::from(is_major)], 1.0, 1e-7, "line hit");
                assert_close(cov[usize::from(!is_major)], 0.0, 1e-7, "other lattice");
            }
            let outside = reference_coverage(
                [expected_extent + 0.001, 0.0],
                [0.025, 0.0],
                [0.0, 0.025],
                settings,
                1.0,
            )
            .unwrap();
            assert_eq!(outside, [0.0; 4]);
        }
    }
    assert_eq!(lattice_coverage(25.0, 0.1, 0.05, 5.0, 20.0), 0.0);
}

#[test]
fn three_fixtures_identical_uniforms_before_and_after() {
    // Captured from Python narwhal3d/grid_render.py before retirement:
    // default:      GridSettings() -> (1.0, 200.0, 10.0, 1.0)
    // fine_spacing: GridSettings(spacing=0.1, line_count=100, major_every=10) -> (0.1, 100.0, 10.0, 1.0)
    // see_through:  GridSettings(spacing=2.5, line_count=23, major_every=5), line_width=1.5 -> (2.5, 23.0, 5.0, 1.5)
    let default_params = grid_parameters(GridSettings::default(), 1.0)
        .unwrap()
        .unwrap();
    assert_eq!(
        default_params,
        GridParams {
            spacing: 1.0,
            line_count: 200.0,
            major_every: 10.0,
            line_width: 1.0,
        }
    );

    let fine_params = grid_parameters(
        GridSettings {
            spacing: 0.1,
            line_count: 100,
            major_every: 10,
            show_grid: true,
            show_axes: true,
        },
        1.0,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        fine_params,
        GridParams {
            spacing: 0.1,
            line_count: 100.0,
            major_every: 10.0,
            line_width: 1.0,
        }
    );

    let see_through_params = grid_parameters(
        GridSettings {
            spacing: 2.5,
            line_count: 23,
            major_every: 5,
            show_grid: true,
            show_axes: true,
        },
        1.5,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        see_through_params,
        GridParams {
            spacing: 2.5,
            line_count: 23.0,
            major_every: 5.0,
            line_width: 1.5,
        }
    );
}

#[test]
fn density_fade_4_to_2_px_bounds_monotone_and_smooth() {
    for period in [1.0, 5.0, 10.0] {
        let values: Vec<f64> = (0..=700)
            .map(|i| density_fade(period * (i as f64) / 1000.0, period))
            .collect();
        // >= 4 px per period (footprint/period <= 0.25) -> 1.0
        assert_eq!(values[0], 1.0);
        assert_eq!(values[250], 1.0);
        // midpoint (footprint/period == 0.375) -> 0.5
        assert_close(values[375], 0.5, 1e-12, "density fade midpoint");
        // <= 2 px per period (footprint/period >= 0.5) -> 0.0
        assert_eq!(values[500], 0.0);
        assert_eq!(values[700], 0.0);
        // Non-increasing everywhere, strictly decreasing inside (0.25, 0.5)
        for pair in values.windows(2) {
            assert!(
                pair[0] >= pair[1],
                "not monotone: {} < {}",
                pair[0],
                pair[1]
            );
        }
        for i in 250..500 {
            assert!(
                values[i] > values[i + 1],
                "not strictly monotone in transition at i={i}: {} <= {}",
                values[i],
                values[i + 1]
            );
        }
        // C1 smoothness at both endpoints
        assert!((values[251] - values[250]).abs() < 5e-5);
        assert!((values[500] - values[499]).abs() < 5e-5);
    }
}

#[test]
fn finite_integral_matches_independent_stripe_sum() {
    let mut rng = Lcg(431);
    for period in [1.0, 3.0, 10.0] {
        for count in [0_i64, 1, 7, 20] {
            let last = (count as f64) * period;
            for _ in 0..80 {
                let x = rng.uniform(-last - period * 2.0, last + period * 2.0);
                let footprint = rng.uniform(0.01, period * 7.0);
                let half = rng.uniform(0.001, period * 0.25);
                let actual = lattice_coverage(x, footprint, half, period, last);
                let expected = enumerated_lattice(x, footprint, half, period, last);
                assert_close(actual, expected, 1e-10, "lattice vs enumerated");
            }
        }
    }
}

#[test]
fn subpixel_filter_continuous_symmetric_and_area_conserving() {
    let values: Vec<f64> = (-20..=20)
        .map(|i| lattice_coverage(1.0 + (i as f64) * 0.01, 0.2, 0.1, 1.0, 3.0))
        .collect();
    assert_close(values[20], 1.0, 1e-12, "center");
    assert_close(values[25], 0.75, 1e-12, "quarter");
    assert_close(values[30], 0.5, 1e-12, "half");
    let max_step = values
        .windows(2)
        .map(|w| (w[0] - w[1]).abs())
        .fold(0.0_f64, f64::max);
    assert!(max_step <= 0.050001, "step discontinuity: {max_step}");
    let area: f64 = values.iter().sum::<f64>() * 0.01;
    assert_close(area, 0.2, 1e-12, "stroke area conservation");
    for (a, b) in values.iter().zip(values.iter().rev()) {
        assert_close(*a, *b, 1e-12, "symmetry");
    }
}

#[test]
fn normal_zoom_keeps_minor_and_major_lines() {
    let settings = GridSettings {
        line_count: 23,
        major_every: 5,
        ..GridSettings::default()
    };
    for pixels in [8.0, 22.0, 26.0, 100.0] {
        let d = 1.0 / pixels;
        for (coord, kind) in [(1.0, 0_usize), (5.0, 1), (-2.0, 0), (-10.0, 1)] {
            let cov = reference_coverage([coord, 2.4], [d, 0.0], [0.0, d], settings, 1.0).unwrap();
            assert_close(cov[kind], 1.0, 1e-7, "expected lattice");
            assert_close(cov[1 - kind], 0.0, 1e-7, "other lattice");
            assert_eq!(cov[2], 0.0);
            assert_eq!(cov[3], 0.0);
        }
    }
}

#[test]
fn major_pixel_width_survives_minor_fade() {
    let settings = GridSettings {
        major_every: 10,
        ..GridSettings::default()
    };
    for footprint in [0.5, 1.0, 2.0, 2.5] {
        let cov =
            reference_coverage([10.0, 14.4], [footprint, 0.0], [0.0, 0.05], settings, 1.0).unwrap();
        assert_eq!(cov[0], 0.0);
        assert_close(cov[1], 1.0, 1e-7, "major survives minor fade");
    }
}

#[test]
fn nyquist_phase_stability_and_anisotropic_fade() {
    let settings = GridSettings {
        line_count: 1000,
        major_every: 10,
        ..GridSettings::default()
    };
    for footprint in [5.0, 10.0, 100.0, 10000.0] {
        for phase in [0.0, 0.1, 0.23, 0.5, 0.9] {
            let cov = reference_coverage(
                [30.0 + phase, 30.4],
                [footprint, 0.0],
                [0.0, footprint],
                settings,
                1.0,
            )
            .unwrap();
            assert_eq!(cov[0], 0.0);
            if footprint <= 10.0 {
                assert_eq!(cov[1], 0.0);
            }
            assert_eq!(density_fade(footprint, 10.0), 0.0);
            assert!(cov.iter().all(|c| c.is_finite() && (0.0..=1.0).contains(c)));
        }
    }
    let resolved = reference_coverage([31.0, 1.0], [5.0, 0.0], [0.0, 0.05], settings, 1.0).unwrap();
    assert_close(resolved[0], 1.0, 1e-7, "resolved horizontal line");
    let unresolved =
        reference_coverage([31.0, 1.4], [5.0, 0.0], [0.0, 0.05], settings, 1.0).unwrap();
    assert_eq!(unresolved[0], 0.0);
}

#[test]
fn l2_width_l1_filter_at_rotated_pixel() {
    let d = 0.05 / 2.0_f64.sqrt();
    let cov =
        reference_coverage([1.0, 2.4], [d, d], [-d, d], GridSettings::default(), 1.0).unwrap();
    assert_close(cov[0], 1.0 / 2.0_f64.sqrt(), 1e-7, "rotated pixel");
}

#[test]
fn axis_switches_and_exact_finite_endpoints() {
    for show_grid in [false, true] {
        for show_axes in [false, true] {
            let settings = GridSettings {
                line_count: 7,
                show_grid,
                show_axes,
                ..GridSettings::default()
            };
            for (uv, index, positive) in [
                ([2.4, 0.0], 2_usize, true),
                ([-2.4, 0.0], 2, false),
                ([0.0, 2.4], 3, true),
                ([0.0, -2.4], 3, false),
            ] {
                let cov = reference_coverage(uv, [0.05, 0.0], [0.0, 0.05], settings, 1.0).unwrap();
                let axis_expected = if show_axes && positive { 1.0 } else { 0.0 };
                let major_expected = if show_grid && !(show_axes && positive) {
                    1.0
                } else {
                    0.0
                };
                assert_close(cov[index], axis_expected, 1e-7, "axis cov");
                assert_close(cov[1], major_expected, 1e-7, "major origin cov");
            }
            let end =
                reference_coverage([7.0, 0.0], [0.05, 0.0], [0.0, 0.05], settings, 1.0).unwrap();
            assert_close(end[2], if show_axes { 0.5 } else { 0.0 }, 1e-7, "endpoint");
            let beyond =
                reference_coverage([7.001, 0.0], [0.05, 0.0], [0.0, 0.05], settings, 1.0).unwrap();
            assert_eq!(beyond, [0.0; 4]);
        }
    }
}

#[test]
fn hidden_invalid_settings_and_interval_coverage_basics() {
    assert_eq!(
        grid_parameters(
            GridSettings {
                show_grid: false,
                show_axes: false,
                ..GridSettings::default()
            },
            1.0
        ),
        Ok(None)
    );
    for step in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            grid_parameters(
                GridSettings {
                    spacing: step,
                    ..GridSettings::default()
                },
                1.0
            ),
            Ok(None)
        );
    }
    for width in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            grid_parameters(GridSettings::default(), width),
            Err(GridParamError::InvalidLineWidth)
        );
    }
    assert_eq!(
        grid_parameters(
            GridSettings {
                spacing: 1e31,
                ..GridSettings::default()
            },
            1.0
        ),
        Err(GridParamError::DimensionsOutOfRange)
    );
    assert_close(
        interval_coverage(0.0, 0.5, -0.25, 0.25),
        1.0,
        1e-12,
        "full interval",
    );
    assert_close(
        interval_coverage(0.25, 0.5, -0.25, 0.25),
        0.5,
        1e-12,
        "half interval",
    );
    assert_close(
        interval_coverage(1.0, 0.5, -0.25, 0.25),
        0.0,
        1e-12,
        "outside interval",
    );
}

#[test]
fn blend_neutral_and_reconstructed_target_in_both_color_spaces() {
    let cases = [
        (
            [193.0, 204.0, 218.0],
            [244.0, 247.0, 251.0],
            GridBlend::Multiply,
        ),
        ([81.0, 81.0, 81.0], [44.0, 44.0, 44.0], GridBlend::Additive),
    ];
    let linear = |byte: f64| -> f64 {
        let s = byte / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    for (fg, bg, mode) in cases {
        let neutral = reference_ink(fg, bg, 0.0, mode, false).unwrap();
        assert_eq!(
            neutral,
            match mode {
                GridBlend::Multiply => [1.0, 1.0, 1.0],
                GridBlend::Additive => [0.0, 0.0, 0.0],
            }
        );
        for srgb in [false, true] {
            for coverage in [0.0, 0.1, 0.5, 1.0] {
                let ink = reference_ink(fg, bg, coverage, mode, srgb).unwrap();
                for i in 0..3 {
                    let b = if srgb { linear(bg[i]) } else { bg[i] / 255.0 };
                    let f = if srgb { linear(fg[i]) } else { fg[i] / 255.0 };
                    let reconstructed = match mode {
                        GridBlend::Multiply => b * ink[i],
                        GridBlend::Additive => b + ink[i],
                    };
                    assert_close(
                        reconstructed,
                        b * (1.0 - coverage) + f * coverage,
                        1e-12,
                        "reconstructed blend",
                    );
                }
            }
        }
    }
    assert!(reference_ink(
        [300.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        0.5,
        GridBlend::Additive,
        false
    )
    .is_err());
}

#[test]
fn ffi_maybe_uninit_overlap_null_and_error_zero_writes() {
    assert_eq!(narwhal_ui_grid_render_abi(), 1);

    let in_size = size_of::<NarwhalGridRenderInput>();
    let out_size = size_of::<NarwhalGridRenderParams>();
    let req = NarwhalGridRenderInput {
        spacing: 2.5,
        line_count: 23,
        major_every: 5,
        line_width: 1.5,
        flags: FLAG_SHOW_GRID | FLAG_SHOW_AXES,
        reserved: 0,
    };

    // 1. MaybeUninit output buffers succeed and initialize properly.
    let mut out_uninit = MaybeUninit::<NarwhalGridRenderParams>::uninit();
    let mut vis_uninit = MaybeUninit::<u32>::uninit();
    let st = unsafe {
        narwhal_ui_grid_render_parameters(
            &req,
            in_size,
            out_uninit.as_mut_ptr(),
            out_size,
            vis_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(st, STATUS_OK);
    let out = unsafe { out_uninit.assume_init() };
    let vis = unsafe { vis_uninit.assume_init() };
    assert_eq!(vis, 1);
    assert_eq!(
        out,
        NarwhalGridRenderParams {
            spacing: 2.5,
            line_count: 23.0,
            major_every: 5.0,
            line_width: 1.5,
        }
    );

    // 2. Null pointers rejected with zero writes.
    let sentinel_out = NarwhalGridRenderParams {
        spacing: 99.0,
        line_count: 99.0,
        major_every: 99.0,
        line_width: 99.0,
    };
    let mut out_buf = sentinel_out;
    let mut vis_buf: u32 = 77;
    assert_eq!(
        unsafe {
            narwhal_ui_grid_render_parameters(
                std::ptr::null(),
                in_size,
                &mut out_buf,
                out_size,
                &mut vis_buf,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(out_buf, sentinel_out);
    assert_eq!(vis_buf, 77);

    assert_eq!(
        unsafe {
            narwhal_ui_grid_render_parameters(
                &req,
                in_size,
                std::ptr::null_mut(),
                out_size,
                &mut vis_buf,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(vis_buf, 77);

    assert_eq!(
        unsafe {
            narwhal_ui_grid_render_parameters(
                &req,
                in_size,
                &mut out_buf,
                out_size,
                std::ptr::null_mut(),
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(out_buf, sentinel_out);

    // 3. Wrong struct sizes rejected with zero writes.
    assert_eq!(
        unsafe {
            narwhal_ui_grid_render_parameters(
                &req,
                in_size - 1,
                &mut out_buf,
                out_size,
                &mut vis_buf,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(
        unsafe {
            narwhal_ui_grid_render_parameters(
                &req,
                in_size,
                &mut out_buf,
                out_size - 1,
                &mut vis_buf,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(out_buf, sentinel_out);
    assert_eq!(vis_buf, 77);

    // 4. Pairwise pointer overlaps rejected with zero writes.
    let mut shared = [0_u64; 8];
    let base = shared.as_mut_ptr();
    // input overlaps output
    assert_eq!(
        unsafe {
            narwhal_ui_grid_render_parameters(
                base as *const NarwhalGridRenderInput,
                in_size,
                base as *mut NarwhalGridRenderParams,
                out_size,
                &mut vis_buf,
            )
        },
        STATUS_ERR_ARG
    );
    // input overlaps out_visible
    assert_eq!(
        unsafe {
            narwhal_ui_grid_render_parameters(
                base as *const NarwhalGridRenderInput,
                in_size,
                &mut out_buf,
                out_size,
                base as *mut u32,
            )
        },
        STATUS_ERR_ARG
    );
    // output overlaps out_visible
    assert_eq!(
        unsafe {
            narwhal_ui_grid_render_parameters(
                &req,
                in_size,
                base as *mut NarwhalGridRenderParams,
                out_size,
                base as *mut u32,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(out_buf, sentinel_out);
    assert_eq!(vis_buf, 77);

    // 5. Invalid flags / reserved / line_width / range -> nonzero status, zero writes.
    let mut bad_flags = req;
    bad_flags.flags = 0b100;
    assert_eq!(
        unsafe {
            narwhal_ui_grid_render_parameters(
                &bad_flags,
                in_size,
                &mut out_buf,
                out_size,
                &mut vis_buf,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(out_buf, sentinel_out);
    assert_eq!(vis_buf, 77);

    let mut bad_reserved = req;
    bad_reserved.reserved = 1;
    assert_eq!(
        unsafe {
            narwhal_ui_grid_render_parameters(
                &bad_reserved,
                in_size,
                &mut out_buf,
                out_size,
                &mut vis_buf,
            )
        },
        STATUS_ERR_ARG
    );

    let mut bad_width = req;
    bad_width.line_width = f64::NAN;
    assert_eq!(
        unsafe {
            narwhal_ui_grid_render_parameters(
                &bad_width,
                in_size,
                &mut out_buf,
                out_size,
                &mut vis_buf,
            )
        },
        STATUS_ERR_LINE_WIDTH
    );
    assert_eq!(out_buf, sentinel_out);
    assert_eq!(vis_buf, 77);

    let mut bad_range = req;
    bad_range.spacing = 1e31;
    assert_eq!(
        unsafe {
            narwhal_ui_grid_render_parameters(
                &bad_range,
                in_size,
                &mut out_buf,
                out_size,
                &mut vis_buf,
            )
        },
        STATUS_ERR_RANGE
    );
    assert_eq!(out_buf, sentinel_out);
    assert_eq!(vis_buf, 77);

    // 6. Hidden grid returns STATUS_OK with out_visible == 0.
    let mut hidden = req;
    hidden.flags = 0;
    assert_eq!(
        unsafe {
            narwhal_ui_grid_render_parameters(
                &hidden,
                in_size,
                &mut out_buf,
                out_size,
                &mut vis_buf,
            )
        },
        STATUS_OK
    );
    assert_eq!(vis_buf, 0);
}
