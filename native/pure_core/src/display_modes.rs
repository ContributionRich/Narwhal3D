//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Deterministic viewport display-mode policy and lookup for `SetDisplayMode`.
//!
//! Owns the canonical shortcut display-mode catalog (`Wireframe`, `Shaded`,
//! `Rendered`, `Ghosted`, `X-Ray`), unbuilt reference display-mode names
//! (`Technical`, `Artistic`, `Pen`, `Arctic`, `Raytraced`, `Monochrome`),
//! shading/overlay parameters, case-insensitive lookup, shortcut resolution,
//! and Blender viewport shading readback classification.
//!
//! It also registers the diagnostic display modes (`Diffuse`, `Chrome`,
//! `Zebra`, `Curvature`, `Min Radius`) with their shader parameters and color
//! ramps. Diagnostic modes are draw-only overlays over the viewport
//! tessellation and are **off by default**: they live in their own registry,
//! are absent from the canonical shortcut catalog, and nothing selects or
//! draws them until the native host enables them.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

const MAX_INPUT: usize = 4096;

/// Number of canonical shortcut viewport display modes in the catalog.
pub const DISPLAY_MODE_COUNT: usize = 5;

/// Number of additional recognized but unbuilt reference display modes.
pub const UNBUILT_MODE_COUNT: usize = 6;

/// Total number of recognized display mode IDs (`0..TOTAL_MODE_COUNT`).
pub const TOTAL_MODE_COUNT: usize = DISPLAY_MODE_COUNT + UNBUILT_MODE_COUNT;

/// Canonical shortcut display-mode IDs (stable catalog order).
pub const DISPLAY_MODE_WIREFRAME: u32 = 0;
pub const DISPLAY_MODE_SHADED: u32 = 1;
pub const DISPLAY_MODE_RENDERED: u32 = 2;
pub const DISPLAY_MODE_GHOSTED: u32 = 3;
pub const DISPLAY_MODE_XRAY: u32 = 4;

/// Additional recognized unbuilt reference display-mode IDs (no Ctrl+Alt shortcut).
pub const DISPLAY_MODE_TECHNICAL: u32 = 5;
pub const DISPLAY_MODE_ARTISTIC: u32 = 6;
pub const DISPLAY_MODE_PEN: u32 = 7;
pub const DISPLAY_MODE_ARCTIC: u32 = 8;
pub const DISPLAY_MODE_RAYTRACED: u32 = 9;
pub const DISPLAY_MODE_MONOCHROME: u32 = 10;

/// Host shading-mode tags returned in `DisplayModePolicy::shading_kind`.
pub const SHADING_WIREFRAME: u32 = 0;
pub const SHADING_SOLID: u32 = 1;
pub const SHADING_SOLID_LIT: u32 = 2;
pub const SHADING_SOLID_GHOSTED: u32 = 3;
pub const SHADING_NONE: u32 = 4;

/// C ABI return codes.
pub const DISPLAY_MODE_OK: i32 = 0;
pub const DISPLAY_MODE_ERR_EMPTY: i32 = 1;
pub const DISPLAY_MODE_ERR_UNKNOWN: i32 = 2;
pub const DISPLAY_MODE_ERR_AMBIGUOUS: i32 = 3;
pub const DISPLAY_MODE_ERR_SHORT: i32 = 4;
pub const DISPLAY_MODE_ERR_INVALID: i32 = -1;

/// OURS (#65): Semi-transparent solid shading alpha for `Ghosted` mode so
/// surfaces remain legible while revealing interior geometry and edges.
pub const GHOSTED_XRAY_ALPHA: f64 = 0.5;

/// C ABI viewport shading policy for one recognized display mode.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayModePolicy {
    pub mode_id: u32,
    pub shading_kind: u32,
    pub shortcut_ascii: u8,
    pub implemented: u8,
    pub show_xray: u8,
    pub show_wireframes: u8,
    pub lit: u8,
    pub _pad: [u8; 3],
    pub xray_alpha: f64,
    pub wireframe_threshold: f64,
    pub wireframe_opacity: f64,
}

const CANONICAL_KEYS: [&str; DISPLAY_MODE_COUNT] =
    ["wireframe", "shaded", "rendered", "ghosted", "xray"];

const UNBUILT_KEYS: [&str; UNBUILT_MODE_COUNT] = [
    "technical",
    "artistic",
    "pen",
    "arctic",
    "raytraced",
    "monochrome",
];

const fn unbuilt_policy(mode_id: u32, shortcut_ascii: u8) -> DisplayModePolicy {
    DisplayModePolicy {
        mode_id,
        shading_kind: SHADING_NONE,
        shortcut_ascii,
        implemented: 0,
        show_xray: 0,
        show_wireframes: 0,
        lit: 0,
        _pad: [0; 3],
        xray_alpha: 1.0,
        wireframe_threshold: 0.0,
        wireframe_opacity: 1.0,
    }
}

/// Canonical shortcut display-mode policies in menu/command order.
///
/// `Wireframe`, `Shaded`, and `Rendered` preserve existing viewport behavior.
/// `Ghosted` uses `OURS (#65)` semi-transparent Blender `SOLID` shading so
/// picking/selection on real geometry is unaffected.
/// `X-Ray` stays explicitly unimplemented (`implemented = 0`) until opaque
/// shading with curves/points/isocurves drawn through surfaces is built.
pub const POLICIES: [DisplayModePolicy; DISPLAY_MODE_COUNT] = [
    DisplayModePolicy {
        mode_id: DISPLAY_MODE_WIREFRAME,
        shading_kind: SHADING_WIREFRAME,
        shortcut_ascii: b'W',
        implemented: 1,
        show_xray: 0,
        show_wireframes: 0,
        lit: 0,
        _pad: [0; 3],
        xray_alpha: 1.0,
        wireframe_threshold: 1.0,
        wireframe_opacity: 1.0,
    },
    DisplayModePolicy {
        mode_id: DISPLAY_MODE_SHADED,
        shading_kind: SHADING_SOLID,
        shortcut_ascii: b'S',
        implemented: 1,
        show_xray: 0,
        show_wireframes: 1,
        lit: 0,
        _pad: [0; 3],
        xray_alpha: 1.0,
        wireframe_threshold: 0.0,
        wireframe_opacity: 1.0,
    },
    DisplayModePolicy {
        mode_id: DISPLAY_MODE_RENDERED,
        shading_kind: SHADING_SOLID_LIT,
        shortcut_ascii: b'R',
        implemented: 1,
        show_xray: 0,
        show_wireframes: 0,
        lit: 1,
        _pad: [0; 3],
        xray_alpha: 1.0,
        wireframe_threshold: 0.0,
        wireframe_opacity: 1.0,
    },
    // OURS (#65): Ghosted uses SOLID shading with show_xray=true, alpha=0.5,
    // and boundary/crease wireframe edges visible (wireframe_threshold=0.0).
    DisplayModePolicy {
        mode_id: DISPLAY_MODE_GHOSTED,
        shading_kind: SHADING_SOLID_GHOSTED,
        shortcut_ascii: b'G',
        implemented: 1,
        show_xray: 1,
        show_wireframes: 1,
        lit: 0,
        _pad: [0; 3],
        xray_alpha: GHOSTED_XRAY_ALPHA,
        wireframe_threshold: 0.0,
        wireframe_opacity: 1.0,
    },
    // X-Ray in the reference CAD application is opaque shading with curves,
    // points, and isocurves visible through surfaces; keep refused until built.
    unbuilt_policy(DISPLAY_MODE_XRAY, b'X'),
];

/// Recognized reference display modes without Ctrl+Alt shortcuts; all refused
/// by name as "not implemented yet".
pub const UNBUILT_REFERENCE_POLICIES: [DisplayModePolicy; UNBUILT_MODE_COUNT] = [
    unbuilt_policy(DISPLAY_MODE_TECHNICAL, 0),
    unbuilt_policy(DISPLAY_MODE_ARTISTIC, 0),
    unbuilt_policy(DISPLAY_MODE_PEN, 0),
    unbuilt_policy(DISPLAY_MODE_ARCTIC, 0),
    unbuilt_policy(DISPLAY_MODE_RAYTRACED, 0),
    unbuilt_policy(DISPLAY_MODE_MONOCHROME, 0),
];

/// Return the policy for any recognized `mode_id`, if in range.
pub fn policy_by_id(mode_id: u32) -> Option<DisplayModePolicy> {
    let idx = mode_id as usize;
    if idx < DISPLAY_MODE_COUNT {
        Some(POLICIES[idx])
    } else if idx < TOTAL_MODE_COUNT {
        Some(UNBUILT_REFERENCE_POLICIES[idx - DISPLAY_MODE_COUNT])
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Diagnostic display modes (registered, off by default)
//
// Diagnostic modes are draw-only shading overlays over the viewport
// tessellation: never a measurement, selection, Undo or export path. They are
// registered with their shader parameters and color ramps, but they stay out
// of `POLICIES` / `UNBUILT_REFERENCE_POLICIES`: the canonical catalog, its IDs
// and its C ABI count are unchanged, so nothing selects, lists or draws them
// by default. Enabling and drawing them is native-host work.
// ---------------------------------------------------------------------------

/// First `DIAGNOSTIC_*` ID. The registry uses its own ID space so a diagnostic
/// ID can never be mistaken for a `DISPLAY_MODE_*` catalog ID.
pub const DIAGNOSTIC_MODE_ID_BASE: u32 = 0x100;

/// Number of registered diagnostic display modes.
pub const DIAGNOSTIC_MODE_COUNT: usize = 5;

/// Diagnostic display-mode IDs (stable registry order).
pub const DIAGNOSTIC_DIFFUSE: u32 = DIAGNOSTIC_MODE_ID_BASE;
pub const DIAGNOSTIC_CHROME: u32 = DIAGNOSTIC_MODE_ID_BASE + 1;
pub const DIAGNOSTIC_ZEBRA: u32 = DIAGNOSTIC_MODE_ID_BASE + 2;
pub const DIAGNOSTIC_CURVATURE: u32 = DIAGNOSTIC_MODE_ID_BASE + 3;
pub const DIAGNOSTIC_MIN_RADIUS: u32 = DIAGNOSTIC_MODE_ID_BASE + 4;

/// Diagnostic shader style tags (`DiagnosticMode::style`), one per diagnostic
/// display mode. The host shader glue switches on these; it owns no parameters.
pub const STYLE_DIFFUSE: u32 = 0;
pub const STYLE_CHROME: u32 = 1;
pub const STYLE_ZEBRA: u32 = 2;
pub const STYLE_CURVATURE: u32 = 3;
pub const STYLE_MIN_RADIUS: u32 = 4;

/// Diffuse diagnostic style (`OURS`): matte lambert ramp with a small ambient
/// floor so faces turned away from the key light stay readable.
pub const DIFFUSE_AMBIENT: f64 = 0.18;
pub const DIFFUSE_RAMP_LOW: [f64; 4] = [0.05, 0.09, 0.16, 1.0];
pub const DIFFUSE_RAMP_MID: [f64; 4] = [0.45, 0.55, 0.68, 1.0];
pub const DIFFUSE_RAMP_HIGH: [f64; 4] = [0.92, 0.95, 1.0, 1.0];

/// Chrome diagnostic style (`OURS`): studio-environment reflection with a
/// horizon ramp and a tight specular highlight.
pub const CHROME_AMBIENT: f64 = 0.05;
pub const CHROME_RAMP_LOW: [f64; 4] = [0.08, 0.09, 0.11, 1.0];
pub const CHROME_RAMP_MID: [f64; 4] = [0.55, 0.58, 0.62, 1.0];
pub const CHROME_RAMP_HIGH: [f64; 4] = [0.98, 0.98, 0.99, 1.0];

/// Zebra diagnostic style (`OURS`): alternating dark/light bands on the
/// reflection direction, one band every `2*pi / ZEBRA_STRIPE_FREQUENCY`
/// radians. Display only: the bands show surface flow, they measure nothing.
pub const ZEBRA_STRIPE_FREQUENCY: f64 = 9.0;
pub const ZEBRA_AMBIENT: f64 = 0.0;
pub const ZEBRA_RAMP_LOW: [f64; 4] = [0.02, 0.02, 0.02, 1.0];
pub const ZEBRA_RAMP_MID: [f64; 4] = [0.5, 0.5, 0.5, 1.0];
pub const ZEBRA_RAMP_HIGH: [f64; 4] = [0.98, 0.98, 0.98, 1.0];

/// Curvature diagnostic style (`OURS`): maps approximate per-pixel normal
/// variation from flat (blue) through green to high curvature (red).
///
/// Display only: this shades the viewport tessellation and is never a
/// measurement. Exact curvature is #978 / #1077.
pub const CURVATURE_SCALE: f64 = 12.0;
pub const CURVATURE_AMBIENT: f64 = 0.0;
pub const CURVATURE_RAMP_LOW: [f64; 4] = [0.10, 0.25, 0.75, 1.0];
pub const CURVATURE_RAMP_MID: [f64; 4] = [0.15, 0.70, 0.25, 1.0];
pub const CURVATURE_RAMP_HIGH: [f64; 4] = [0.85, 0.10, 0.08, 1.0];

/// Min Radius diagnostic style (`OURS`): the same approximate normal
/// variation, inverted so a small radius (high curvature) reads red.
///
/// Display only: this is not a minimum-radius measurement; the exact value is
/// a measurement path, not this overlay.
pub const MIN_RADIUS_SCALE: f64 = 12.0;
pub const MIN_RADIUS_AMBIENT: f64 = 0.0;
pub const MIN_RADIUS_RAMP_LOW: [f64; 4] = [0.85, 0.10, 0.08, 1.0];
pub const MIN_RADIUS_RAMP_MID: [f64; 4] = [0.90, 0.75, 0.10, 1.0];
pub const MIN_RADIUS_RAMP_HIGH: [f64; 4] = [0.10, 0.25, 0.75, 1.0];

/// One registered diagnostic display mode.
///
/// The fields are shader inputs, not measurements: the host paints them over
/// the tessellated viewport and never reads them back into the document.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiagnosticMode {
    /// Stable registry ID (`DIAGNOSTIC_*`).
    pub id: u32,
    /// Catalog name shown by the command line and the Display panel once the
    /// native host enables the mode.
    pub name: &'static str,
    /// Style tag the host shader switches on.
    pub style: u32,
    /// Stripe density (Zebra), in radians of reflection angle.
    pub stripe_frequency: f64,
    /// Curvature response (Curvature / Min Radius), in 1/model units.
    pub curvature_scale: f64,
    /// Ambient floor added after the ramp.
    pub ambient: f64,
    pub ramp_low: [f64; 4],
    pub ramp_mid: [f64; 4],
    pub ramp_high: [f64; 4],
}

// One flat const constructor keeps each registry row readable; the struct is
// plain data, so the argument count is not a design smell here.
#[allow(clippy::too_many_arguments)]
const fn diagnostic_mode(
    id: u32,
    name: &'static str,
    style: u32,
    stripe_frequency: f64,
    curvature_scale: f64,
    ambient: f64,
    ramp_low: [f64; 4],
    ramp_mid: [f64; 4],
    ramp_high: [f64; 4],
) -> DiagnosticMode {
    DiagnosticMode {
        id,
        name,
        style,
        stripe_frequency,
        curvature_scale,
        ambient,
        ramp_low,
        ramp_mid,
        ramp_high,
    }
}

/// Registered diagnostic display modes, in registry order.
pub const DIAGNOSTIC_MODES: [DiagnosticMode; DIAGNOSTIC_MODE_COUNT] = [
    diagnostic_mode(
        DIAGNOSTIC_DIFFUSE,
        "Diffuse",
        STYLE_DIFFUSE,
        0.0,
        0.0,
        DIFFUSE_AMBIENT,
        DIFFUSE_RAMP_LOW,
        DIFFUSE_RAMP_MID,
        DIFFUSE_RAMP_HIGH,
    ),
    diagnostic_mode(
        DIAGNOSTIC_CHROME,
        "Chrome",
        STYLE_CHROME,
        0.0,
        0.0,
        CHROME_AMBIENT,
        CHROME_RAMP_LOW,
        CHROME_RAMP_MID,
        CHROME_RAMP_HIGH,
    ),
    diagnostic_mode(
        DIAGNOSTIC_ZEBRA,
        "Zebra",
        STYLE_ZEBRA,
        ZEBRA_STRIPE_FREQUENCY,
        0.0,
        ZEBRA_AMBIENT,
        ZEBRA_RAMP_LOW,
        ZEBRA_RAMP_MID,
        ZEBRA_RAMP_HIGH,
    ),
    diagnostic_mode(
        DIAGNOSTIC_CURVATURE,
        "Curvature",
        STYLE_CURVATURE,
        0.0,
        CURVATURE_SCALE,
        CURVATURE_AMBIENT,
        CURVATURE_RAMP_LOW,
        CURVATURE_RAMP_MID,
        CURVATURE_RAMP_HIGH,
    ),
    diagnostic_mode(
        DIAGNOSTIC_MIN_RADIUS,
        "Min Radius",
        STYLE_MIN_RADIUS,
        0.0,
        MIN_RADIUS_SCALE,
        MIN_RADIUS_AMBIENT,
        MIN_RADIUS_RAMP_LOW,
        MIN_RADIUS_RAMP_MID,
        MIN_RADIUS_RAMP_HIGH,
    ),
];

/// Return the registered diagnostic mode with `id`, if any.
pub fn diagnostic_mode_by_id(id: u32) -> Option<DiagnosticMode> {
    DIAGNOSTIC_MODES.iter().copied().find(|m| m.id == id)
}

/// Trimmed, `_`/`-`/space separators stripped (leading macro prefix or
/// between words, e.g. `Min_Radius`, `Min-Radius`, `Min Radius`), lowercased.
fn normalize_mode_text(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|&c| c != '-' && c != ' ' && c != '_')
        .flat_map(char::to_lowercase)
        .collect()
}

/// Resolve a registered diagnostic-mode name (case-insensitive, `_`/`-`/space
/// stripped). Unlike `lookup_mode` this is an exact-name registry lookup: the
/// modes are off by default, so no prefix ever selects one.
pub fn lookup_diagnostic_mode(text: &str) -> Option<DiagnosticMode> {
    let normalized = normalize_mode_text(text);
    if normalized.is_empty() {
        return None;
    }
    DIAGNOSTIC_MODES
        .iter()
        .copied()
        .find(|m| normalize_mode_text(m.name) == normalized)
}

/// C ABI shader parameters for one diagnostic display mode.
///
/// The host shader glue reads these; the values, ramps and meanings stay here
/// so the shader owns no tuning constants of its own.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiagnosticStyle {
    /// `DIAGNOSTIC_*` registry ID (never a `DISPLAY_MODE_*` catalog ID).
    pub mode_id: u32,
    pub style: u32,
    pub _pad: [u32; 2],
    /// Stripe density (Zebra), in radians of reflection angle.
    pub stripe_frequency: f64,
    /// Curvature response (Curvature / Min Radius), in 1/model units.
    pub curvature_scale: f64,
    /// Ambient floor added after the ramp.
    pub ambient: f64,
    pub ramp_low: [f64; 4],
    pub ramp_mid: [f64; 4],
    pub ramp_high: [f64; 4],
}

/// Shader parameters for a registered diagnostic mode, if `id` is one.
pub fn diagnostic_style_by_id(id: u32) -> Option<DiagnosticStyle> {
    diagnostic_mode_by_id(id).map(|m| DiagnosticStyle {
        mode_id: m.id,
        style: m.style,
        _pad: [0; 2],
        stripe_frequency: m.stripe_frequency,
        curvature_scale: m.curvature_scale,
        ambient: m.ambient,
        ramp_low: m.ramp_low,
        ramp_mid: m.ramp_mid,
        ramp_high: m.ramp_high,
    })
}

/// Result of resolving a user-typed display mode string.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LookupResult {
    Found(DisplayModePolicy),
    Empty,
    Unknown,
    Ambiguous(u32),
}

/// Resolve a display mode name (case-insensitive, `_`/`-` macro prefixes and
/// hyphens stripped). Exact matches win; shortcut catalog prefixes take
/// precedence over unbuilt non-shortcut modes so single-letter prefixes like
/// `r` continue to resolve unambiguously to `Rendered`.
pub fn lookup_mode(text: &str) -> LookupResult {
    let trimmed = text.trim().trim_start_matches(['_', '-']);
    let normalized: String = trimmed
        .chars()
        .filter(|&c| c != '-')
        .flat_map(char::to_lowercase)
        .collect();
    if normalized.is_empty() {
        return LookupResult::Empty;
    }
    for (idx, key) in CANONICAL_KEYS.iter().enumerate() {
        if *key == normalized {
            return LookupResult::Found(POLICIES[idx]);
        }
    }
    for (idx, key) in UNBUILT_KEYS.iter().enumerate() {
        if *key == normalized {
            return LookupResult::Found(UNBUILT_REFERENCE_POLICIES[idx]);
        }
    }
    let mut mask: u32 = 0;
    let mut last_idx: usize = 0;
    for (idx, key) in CANONICAL_KEYS.iter().enumerate() {
        if key.starts_with(normalized.as_str()) {
            mask |= 1u32 << idx;
            last_idx = idx;
        }
    }
    match mask.count_ones() {
        1 => return LookupResult::Found(POLICIES[last_idx]),
        n if n > 1 => return LookupResult::Ambiguous(mask),
        _ => {}
    }
    let mut unbuilt_mask: u32 = 0;
    let mut last_unbuilt: usize = 0;
    for (idx, key) in UNBUILT_KEYS.iter().enumerate() {
        if key.starts_with(normalized.as_str()) {
            unbuilt_mask |= 1u32 << (DISPLAY_MODE_COUNT + idx);
            last_unbuilt = idx;
        }
    }
    match unbuilt_mask.count_ones() {
        0 => LookupResult::Unknown,
        1 => LookupResult::Found(UNBUILT_REFERENCE_POLICIES[last_unbuilt]),
        _ => LookupResult::Ambiguous(unbuilt_mask),
    }
}

/// Resolve a display mode by its `Ctrl+Alt+<letter>` shortcut (case-insensitive).
pub fn policy_by_shortcut(shortcut: u8) -> Option<DisplayModePolicy> {
    let upper = shortcut.to_ascii_uppercase();
    POLICIES.iter().copied().find(|p| p.shortcut_ascii == upper)
}

/// Classify a Blender viewport's live shading state back to a canonical mode ID.
pub fn mode_from_shading(shading_type: &str, lit: bool, show_xray: bool, _xray_alpha: f64) -> u32 {
    if shading_type == "WIREFRAME" {
        return DISPLAY_MODE_WIREFRAME;
    }
    if shading_type == "MATERIAL" || shading_type == "RENDERED" || lit {
        return DISPLAY_MODE_RENDERED;
    }
    if show_xray {
        return DISPLAY_MODE_GHOSTED;
    }
    DISPLAY_MODE_SHADED
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return None;
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> bool {
    match (a, b) {
        (Some((a0, a1)), Some((b0, b1))) => a0 < b1 && b0 < a1,
        _ => false,
    }
}

/// Return the number of canonical shortcut display modes in the catalog.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_display_mode_count() -> u32 {
    DISPLAY_MODE_COUNT as u32
}

/// Write the policy for `mode_id` into `out_policy`.
///
/// Returns `DISPLAY_MODE_OK` (0) on success, `DISPLAY_MODE_ERR_UNKNOWN` (2) if
/// `mode_id` is out of range, or `DISPLAY_MODE_ERR_INVALID` (-1) on invalid pointer.
///
/// # Safety
/// `out_policy` must reference one writable, aligned `DisplayModePolicy`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_display_mode_policy(
    mode_id: u32,
    out_policy: *mut DisplayModePolicy,
) -> i32 {
    if !raw_span_is_valid(out_policy.cast_const(), 1) {
        return DISPLAY_MODE_ERR_INVALID;
    }
    let Some(policy) = policy_by_id(mode_id) else {
        return DISPLAY_MODE_ERR_UNKNOWN;
    };
    unsafe { out_policy.write(policy) };
    DISPLAY_MODE_OK
}

/// Two-pass catalog copy of all canonical shortcut display-mode policies.
///
/// Always writes `DISPLAY_MODE_COUNT` to `out_written`. If `capacity < DISPLAY_MODE_COUNT`,
/// returns `DISPLAY_MODE_ERR_SHORT` (4) without writing to `out_policies`.
///
/// # Safety
/// `out_written` must reference one writable `usize`; when `capacity > 0`,
/// `out_policies` must reference `capacity` writable `DisplayModePolicy` slots;
/// `out_policies` and `out_written` must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_display_mode_catalog(
    out_policies: *mut DisplayModePolicy,
    capacity: usize,
    out_written: *mut usize,
) -> i32 {
    if !raw_span_is_valid(out_written.cast_const(), 1)
        || !raw_span_is_valid(out_policies.cast_const(), capacity)
    {
        return DISPLAY_MODE_ERR_INVALID;
    }
    let policies_range = byte_range(out_policies.cast_const(), capacity);
    let written_range = byte_range(out_written.cast_const(), 1);
    if ranges_overlap(policies_range, written_range) {
        return DISPLAY_MODE_ERR_INVALID;
    }
    unsafe { out_written.write(DISPLAY_MODE_COUNT) };
    if capacity < DISPLAY_MODE_COUNT {
        return DISPLAY_MODE_ERR_SHORT;
    }
    unsafe {
        ptr::copy_nonoverlapping(POLICIES.as_ptr(), out_policies, DISPLAY_MODE_COUNT);
    }
    DISPLAY_MODE_OK
}

/// Resolve a UTF-8 display-mode query into `out_policy` and `out_ambiguous_mask`.
///
/// On `DISPLAY_MODE_OK` (0): writes `out_policy` and writes `0` to `out_ambiguous_mask`.
/// On `DISPLAY_MODE_ERR_AMBIGUOUS` (3): writes the matching mode bitmask to
/// `out_ambiguous_mask` and leaves `out_policy` untouched.
/// On `DISPLAY_MODE_ERR_EMPTY` (1), `DISPLAY_MODE_ERR_UNKNOWN` (2), or
/// `DISPLAY_MODE_ERR_INVALID` (-1): leaves both outputs untouched.
///
/// # Safety
/// `input` must reference `input_len` readable bytes (or null when `input_len == 0`),
/// `out_policy` and `out_ambiguous_mask` must reference valid writable aligned
/// outputs, and none of the three spans may overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_display_mode_lookup(
    input: *const u8,
    input_len: usize,
    out_policy: *mut DisplayModePolicy,
    out_ambiguous_mask: *mut u32,
) -> i32 {
    if input_len > MAX_INPUT
        || !raw_span_is_valid(input, input_len)
        || !raw_span_is_valid(out_policy.cast_const(), 1)
        || !raw_span_is_valid(out_ambiguous_mask.cast_const(), 1)
    {
        return DISPLAY_MODE_ERR_INVALID;
    }
    let in_range = byte_range(input, input_len);
    let policy_range = byte_range(out_policy.cast_const(), 1);
    let mask_range = byte_range(out_ambiguous_mask.cast_const(), 1);
    if ranges_overlap(in_range, policy_range)
        || ranges_overlap(in_range, mask_range)
        || ranges_overlap(policy_range, mask_range)
    {
        return DISPLAY_MODE_ERR_INVALID;
    }
    let Some(bytes) = (unsafe { checked_slice(input, input_len) }) else {
        return DISPLAY_MODE_ERR_INVALID;
    };
    let Ok(query_text) = std::str::from_utf8(bytes) else {
        return DISPLAY_MODE_ERR_INVALID;
    };
    match lookup_mode(query_text) {
        LookupResult::Found(policy) => {
            unsafe {
                out_policy.write(policy);
                out_ambiguous_mask.write(0);
            }
            DISPLAY_MODE_OK
        }
        LookupResult::Empty => DISPLAY_MODE_ERR_EMPTY,
        LookupResult::Unknown => DISPLAY_MODE_ERR_UNKNOWN,
        LookupResult::Ambiguous(mask) => {
            unsafe { out_ambiguous_mask.write(mask) };
            DISPLAY_MODE_ERR_AMBIGUOUS
        }
    }
}

/// Resolve a single ASCII shortcut letter into `out_policy`.
///
/// # Safety
/// `out_policy` must reference one writable, aligned `DisplayModePolicy`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_display_mode_by_shortcut(
    shortcut: u8,
    out_policy: *mut DisplayModePolicy,
) -> i32 {
    if !raw_span_is_valid(out_policy.cast_const(), 1) {
        return DISPLAY_MODE_ERR_INVALID;
    }
    let Some(policy) = policy_by_shortcut(shortcut) else {
        return DISPLAY_MODE_ERR_UNKNOWN;
    };
    unsafe { out_policy.write(policy) };
    DISPLAY_MODE_OK
}

/// Write the diagnostic shader parameters for `mode_id` into `out_style`.
///
/// `mode_id` is a `DIAGNOSTIC_*` registry ID, not a `DISPLAY_MODE_*` catalog ID.
/// Registered diagnostic modes are off by default; this only publishes their
/// parameters to a host that has already decided to draw one.
///
/// Returns `DISPLAY_MODE_OK` (0) on success, `DISPLAY_MODE_ERR_UNKNOWN` (2) when
/// `mode_id` is not a registered diagnostic mode, or `DISPLAY_MODE_ERR_INVALID`
/// (-1) on an invalid output pointer.
///
/// # Safety
/// `out_style` must reference one writable, aligned `DiagnosticStyle`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_display_mode_diagnostic_style(
    mode_id: u32,
    out_style: *mut DiagnosticStyle,
) -> i32 {
    if !raw_span_is_valid(out_style.cast_const(), 1) {
        return DISPLAY_MODE_ERR_INVALID;
    }
    let Some(style) = diagnostic_style_by_id(mode_id) else {
        return DISPLAY_MODE_ERR_UNKNOWN;
    };
    unsafe { out_style.write(style) };
    DISPLAY_MODE_OK
}

/// Classify Blender viewport shading parameters into a canonical `mode_id`.
///
/// # Safety
/// `shading_type` must reference `shading_len` readable bytes (or null when
/// `shading_len == 0`), `out_mode_id` must reference one writable `u32`, and
/// the two spans must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_display_mode_from_shading(
    shading_type: *const u8,
    shading_len: usize,
    lit: u8,
    show_xray: u8,
    xray_alpha: f64,
    out_mode_id: *mut u32,
) -> i32 {
    if shading_len > MAX_INPUT
        || lit > 1
        || show_xray > 1
        || !xray_alpha.is_finite()
        || !raw_span_is_valid(shading_type, shading_len)
        || !raw_span_is_valid(out_mode_id.cast_const(), 1)
    {
        return DISPLAY_MODE_ERR_INVALID;
    }
    let in_range = byte_range(shading_type, shading_len);
    let out_range = byte_range(out_mode_id.cast_const(), 1);
    if ranges_overlap(in_range, out_range) {
        return DISPLAY_MODE_ERR_INVALID;
    }
    let Some(bytes) = (unsafe { checked_slice(shading_type, shading_len) }) else {
        return DISPLAY_MODE_ERR_INVALID;
    };
    let Ok(shading_text) = std::str::from_utf8(bytes) else {
        return DISPLAY_MODE_ERR_INVALID;
    };
    let mode_id = mode_from_shading(shading_text, lit != 0, show_xray != 0, xray_alpha);
    unsafe { out_mode_id.write(mode_id) };
    DISPLAY_MODE_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    #[test]
    fn catalog_defines_four_implemented_modes_and_unbuilt_xray() {
        assert_eq!(narwhal_pure_core_display_mode_count(), 5);

        let wf = policy_by_id(DISPLAY_MODE_WIREFRAME).unwrap();
        assert_eq!(wf.shading_kind, SHADING_WIREFRAME);
        assert_eq!(wf.shortcut_ascii, b'W');
        assert_eq!(wf.implemented, 1);
        assert_eq!(wf.show_xray, 0);
        assert_eq!(wf.show_wireframes, 0);
        assert_eq!(wf.wireframe_threshold, 1.0);

        let sh = policy_by_id(DISPLAY_MODE_SHADED).unwrap();
        assert_eq!(sh.shading_kind, SHADING_SOLID);
        assert_eq!(sh.shortcut_ascii, b'S');
        assert_eq!(sh.implemented, 1);
        assert_eq!(sh.show_xray, 0);
        assert_eq!(sh.show_wireframes, 1);
        assert_eq!(sh.wireframe_threshold, 0.0);

        let rd = policy_by_id(DISPLAY_MODE_RENDERED).unwrap();
        assert_eq!(rd.shading_kind, SHADING_SOLID_LIT);
        assert_eq!(rd.shortcut_ascii, b'R');
        assert_eq!(rd.implemented, 1);
        assert_eq!(rd.lit, 1);
        assert_eq!(rd.show_xray, 0);
        assert_eq!(rd.show_wireframes, 0);

        let gh = policy_by_id(DISPLAY_MODE_GHOSTED).unwrap();
        assert_eq!(gh.shading_kind, SHADING_SOLID_GHOSTED);
        assert_eq!(gh.shortcut_ascii, b'G');
        assert_eq!(gh.implemented, 1);
        assert_eq!(gh.show_xray, 1);
        assert_eq!(gh.show_wireframes, 1);
        assert_eq!(gh.xray_alpha, GHOSTED_XRAY_ALPHA);
        assert_eq!(gh.wireframe_threshold, 0.0);

        let xr = policy_by_id(DISPLAY_MODE_XRAY).unwrap();
        assert_eq!(xr.shading_kind, SHADING_NONE);
        assert_eq!(xr.shortcut_ascii, b'X');
        assert_eq!(xr.implemented, 0);

        let mono = policy_by_id(DISPLAY_MODE_MONOCHROME).unwrap();
        assert_eq!(mono.shading_kind, SHADING_NONE);
        assert_eq!(mono.shortcut_ascii, 0);
        assert_eq!(mono.implemented, 0);

        assert!(policy_by_id(99).is_none());
    }

    #[test]
    fn lookup_handles_exact_prefix_macro_unbuilt_and_unknowns() {
        assert_eq!(
            lookup_mode("Ghosted"),
            LookupResult::Found(POLICIES[DISPLAY_MODE_GHOSTED as usize])
        );
        assert_eq!(
            lookup_mode("_ghost"),
            LookupResult::Found(POLICIES[DISPLAY_MODE_GHOSTED as usize])
        );
        assert_eq!(
            lookup_mode("X-Ray"),
            LookupResult::Found(POLICIES[DISPLAY_MODE_XRAY as usize])
        );
        assert_eq!(
            lookup_mode("-_XRay"),
            LookupResult::Found(POLICIES[DISPLAY_MODE_XRAY as usize])
        );
        assert_eq!(
            lookup_mode("xr"),
            LookupResult::Found(POLICIES[DISPLAY_MODE_XRAY as usize])
        );
        assert_eq!(
            lookup_mode("sh"),
            LookupResult::Found(POLICIES[DISPLAY_MODE_SHADED as usize])
        );
        // Single-letter 'r' must stay unambiguous for Rendered despite Raytraced.
        assert_eq!(
            lookup_mode("r"),
            LookupResult::Found(POLICIES[DISPLAY_MODE_RENDERED as usize])
        );
        // Real unbuilt reference modes resolve with implemented == 0.
        assert_eq!(
            lookup_mode("Monochrome"),
            LookupResult::Found(policy_by_id(DISPLAY_MODE_MONOCHROME).unwrap())
        );
        assert_eq!(
            lookup_mode("_mono"),
            LookupResult::Found(policy_by_id(DISPLAY_MODE_MONOCHROME).unwrap())
        );
        assert_eq!(
            lookup_mode("Raytraced"),
            LookupResult::Found(policy_by_id(DISPLAY_MODE_RAYTRACED).unwrap())
        );
        assert_eq!(
            lookup_mode("ar"),
            LookupResult::Ambiguous(
                (1u32 << DISPLAY_MODE_ARTISTIC) | (1u32 << DISPLAY_MODE_ARCTIC)
            )
        );
        assert_eq!(lookup_mode("NotARealMode"), LookupResult::Unknown);
        assert_eq!(lookup_mode("   "), LookupResult::Empty);
        assert_eq!(lookup_mode("_-"), LookupResult::Empty);
    }

    #[test]
    fn shading_readback_distinguishes_all_implemented_modes() {
        assert_eq!(
            mode_from_shading("WIREFRAME", false, false, 1.0),
            DISPLAY_MODE_WIREFRAME
        );
        assert_eq!(
            mode_from_shading("SOLID", false, false, 1.0),
            DISPLAY_MODE_SHADED
        );
        assert_eq!(
            mode_from_shading("SOLID", true, false, 1.0),
            DISPLAY_MODE_RENDERED
        );
        assert_eq!(
            mode_from_shading("MATERIAL", false, false, 1.0),
            DISPLAY_MODE_RENDERED
        );
        assert_eq!(
            mode_from_shading("SOLID", false, true, GHOSTED_XRAY_ALPHA),
            DISPLAY_MODE_GHOSTED
        );
        assert_eq!(
            mode_from_shading("SOLID", false, true, 0.35),
            DISPLAY_MODE_GHOSTED
        );
    }

    #[test]
    fn diagnostic_modes_are_registered_off_by_default() {
        assert_eq!(DIAGNOSTIC_MODE_COUNT, 5);
        // The canonical shortcut catalog is unchanged, so no diagnostic mode
        // is selectable, listed in the panel or drawn by the existing host.
        assert_eq!(narwhal_pure_core_display_mode_count(), 5);
        assert_eq!(TOTAL_MODE_COUNT, 11);
        for mode in DIAGNOSTIC_MODES {
            assert!(mode.id >= DIAGNOSTIC_MODE_ID_BASE);
            assert!(!mode.name.is_empty());
            // Registered by ID and by name...
            assert_eq!(diagnostic_mode_by_id(mode.id), Some(mode));
            assert_eq!(
                lookup_diagnostic_mode(&mode.name.to_lowercase()),
                Some(mode)
            );
            // ...but absent from the live catalog, its lookup and its ID space.
            assert_eq!(lookup_mode(mode.name), LookupResult::Unknown);
            assert!(policy_by_id(mode.id).is_none());
        }
        // Registry IDs are stable, distinct and never reused by the catalog.
        assert_eq!(DIAGNOSTIC_MODES[0].id, DIAGNOSTIC_DIFFUSE);
        assert_eq!(DIAGNOSTIC_MODES[1].id, DIAGNOSTIC_CHROME);
        assert_eq!(DIAGNOSTIC_MODES[2].id, DIAGNOSTIC_ZEBRA);
        assert_eq!(DIAGNOSTIC_MODES[3].id, DIAGNOSTIC_CURVATURE);
        assert_eq!(DIAGNOSTIC_MODES[4].id, DIAGNOSTIC_MIN_RADIUS);
        // No diagnostic mode hijacks an existing Ctrl+Alt shortcut.
        assert!(policy_by_shortcut(b'D').is_none());
        assert!(policy_by_shortcut(b'C').is_none());
    }

    #[test]
    fn diagnostic_styles_are_rust_owned_and_reject_catalog_ids() {
        // Pinned literals: the host shader reads these numbers, so a change to
        // any constant must turn this test red (see
        // `tests/display_mode_mutations.rs` for the mutation run).
        let diffuse = diagnostic_style_by_id(DIAGNOSTIC_DIFFUSE).unwrap();
        assert_eq!(diffuse.mode_id, 0x100);
        assert_eq!(diffuse.style, 0);
        assert_eq!(diffuse.stripe_frequency, 0.0);
        assert_eq!(diffuse.curvature_scale, 0.0);
        assert_eq!(diffuse.ambient, 0.18);
        assert_eq!(diffuse.ramp_low, [0.05, 0.09, 0.16, 1.0]);
        assert_eq!(diffuse.ramp_mid, [0.45, 0.55, 0.68, 1.0]);
        assert_eq!(diffuse.ramp_high, [0.92, 0.95, 1.0, 1.0]);

        let chrome = diagnostic_style_by_id(DIAGNOSTIC_CHROME).unwrap();
        assert_eq!(chrome.mode_id, 0x101);
        assert_eq!(chrome.style, 1);
        assert_eq!(chrome.ambient, 0.05);
        assert_eq!(chrome.ramp_low, [0.08, 0.09, 0.11, 1.0]);
        assert_eq!(chrome.ramp_mid, [0.55, 0.58, 0.62, 1.0]);
        assert_eq!(chrome.ramp_high, [0.98, 0.98, 0.99, 1.0]);

        let zebra = diagnostic_style_by_id(DIAGNOSTIC_ZEBRA).unwrap();
        assert_eq!(zebra.mode_id, 0x102);
        assert_eq!(zebra.style, 2);
        assert_eq!(zebra.stripe_frequency, 9.0);
        assert_eq!(zebra.curvature_scale, 0.0);
        assert_eq!(zebra.ambient, 0.0);
        assert_eq!(zebra.ramp_low, [0.02, 0.02, 0.02, 1.0]);
        assert_eq!(zebra.ramp_mid, [0.5, 0.5, 0.5, 1.0]);
        assert_eq!(zebra.ramp_high, [0.98, 0.98, 0.98, 1.0]);

        let curvature = diagnostic_style_by_id(DIAGNOSTIC_CURVATURE).unwrap();
        assert_eq!(curvature.mode_id, 0x103);
        assert_eq!(curvature.style, 3);
        assert_eq!(curvature.curvature_scale, 12.0);
        assert_eq!(curvature.ambient, 0.0);
        assert_eq!(curvature.ramp_low, [0.10, 0.25, 0.75, 1.0]);
        assert_eq!(curvature.ramp_mid, [0.15, 0.70, 0.25, 1.0]);
        assert_eq!(curvature.ramp_high, [0.85, 0.10, 0.08, 1.0]);

        let min_radius = diagnostic_style_by_id(DIAGNOSTIC_MIN_RADIUS).unwrap();
        assert_eq!(min_radius.mode_id, 0x104);
        assert_eq!(min_radius.style, 4);
        assert_eq!(min_radius.curvature_scale, 12.0);
        assert_eq!(min_radius.ramp_low, [0.85, 0.10, 0.08, 1.0]);
        assert_eq!(min_radius.ramp_mid, [0.90, 0.75, 0.10, 1.0]);
        assert_eq!(min_radius.ramp_high, [0.10, 0.25, 0.75, 1.0]);

        // Catalog IDs never alias a diagnostic style.
        for mode_id in 0..TOTAL_MODE_COUNT as u32 {
            assert!(diagnostic_style_by_id(mode_id).is_none(), "{mode_id}");
        }

        let mut out = MaybeUninit::<DiagnosticStyle>::uninit();
        let rc = unsafe {
            narwhal_pure_core_display_mode_diagnostic_style(DIAGNOSTIC_CHROME, out.as_mut_ptr())
        };
        assert_eq!(rc, DISPLAY_MODE_OK);
        assert_eq!(unsafe { out.assume_init() }, chrome);

        let rc_unknown = unsafe {
            narwhal_pure_core_display_mode_diagnostic_style(DISPLAY_MODE_SHADED, out.as_mut_ptr())
        };
        assert_eq!(rc_unknown, DISPLAY_MODE_ERR_UNKNOWN);

        let rc_null = unsafe {
            narwhal_pure_core_display_mode_diagnostic_style(DIAGNOSTIC_DIFFUSE, ptr::null_mut())
        };
        assert_eq!(rc_null, DISPLAY_MODE_ERR_INVALID);
    }

    #[test]
    fn diagnostic_lookup_is_exact_name_only_and_separator_insensitive() {
        let diffuse = diagnostic_mode_by_id(DIAGNOSTIC_DIFFUSE).unwrap();
        for query in [
            "Diffuse",
            "diffuse",
            "DIFFUSE",
            " Diffuse ",
            "_Diffuse",
            "-Diffuse",
        ] {
            assert_eq!(lookup_diagnostic_mode(query), Some(diffuse), "{query}");
        }
        let min_radius = diagnostic_mode_by_id(DIAGNOSTIC_MIN_RADIUS).unwrap();
        for query in [
            "Min Radius",
            "MinRadius",
            "minradius",
            "min-radius",
            "min radius",
            "Min_Radius",
            "min_radius",
            "_Min Radius",
            "MIN RADIUS",
        ] {
            assert_eq!(lookup_diagnostic_mode(query), Some(min_radius), "{query}");
        }
        // Exact names only: prefixes never select an off-by-default mode.
        for query in [
            "", "   ", "_-", "D", "Di", "C", "Cu", "ch", "DiffuseX", "XDiffuse",
        ] {
            assert_eq!(lookup_diagnostic_mode(query), None, "{query}");
        }
    }

    #[test]
    fn ffi_catalog_handles_short_and_ok_with_maybe_uninit() {
        let mut written = MaybeUninit::<usize>::uninit();
        let rc = unsafe {
            narwhal_pure_core_display_mode_catalog(ptr::null_mut(), 0, written.as_mut_ptr())
        };
        assert_eq!(rc, DISPLAY_MODE_ERR_SHORT);
        assert_eq!(unsafe { written.assume_init() }, DISPLAY_MODE_COUNT);

        let mut short_buf = [MaybeUninit::<DisplayModePolicy>::uninit(); 2];
        let rc_short = unsafe {
            narwhal_pure_core_display_mode_catalog(
                short_buf.as_mut_ptr().cast(),
                short_buf.len(),
                written.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, DISPLAY_MODE_ERR_SHORT);
        assert_eq!(unsafe { written.assume_init() }, DISPLAY_MODE_COUNT);

        let mut full_buf = [MaybeUninit::<DisplayModePolicy>::uninit(); DISPLAY_MODE_COUNT];
        let rc_ok = unsafe {
            narwhal_pure_core_display_mode_catalog(
                full_buf.as_mut_ptr().cast(),
                full_buf.len(),
                written.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, DISPLAY_MODE_OK);
        assert_eq!(unsafe { written.assume_init() }, DISPLAY_MODE_COUNT);
        for (i, slot) in full_buf.iter().enumerate() {
            assert_eq!(unsafe { slot.assume_init() }, POLICIES[i]);
        }
    }

    #[test]
    fn ffi_lookup_and_readback_handle_maybe_uninit_and_overlap_checks() {
        let query = b"X-Ray";
        let mut out_policy = MaybeUninit::<DisplayModePolicy>::uninit();
        let mut out_mask = MaybeUninit::<u32>::uninit();
        let rc = unsafe {
            narwhal_pure_core_display_mode_lookup(
                query.as_ptr(),
                query.len(),
                out_policy.as_mut_ptr(),
                out_mask.as_mut_ptr(),
            )
        };
        assert_eq!(rc, DISPLAY_MODE_OK);
        assert_eq!(
            unsafe { out_policy.assume_init() },
            POLICIES[DISPLAY_MODE_XRAY as usize]
        );
        assert_eq!(unsafe { out_mask.assume_init() }, 0);

        // Overlap between out_policy and out_ambiguous_mask must be rejected.
        let mut overlap_storage = MaybeUninit::<DisplayModePolicy>::uninit();
        let overlap_rc = unsafe {
            narwhal_pure_core_display_mode_lookup(
                query.as_ptr(),
                query.len(),
                overlap_storage.as_mut_ptr(),
                overlap_storage.as_mut_ptr().cast::<u32>(),
            )
        };
        assert_eq!(overlap_rc, DISPLAY_MODE_ERR_INVALID);

        // Overlap between input and out_policy must be rejected.
        let mut buf = [0u8; 64];
        buf[..5].copy_from_slice(b"Ghost");
        let aligned_ptr = buf.as_mut_ptr();
        let offset = aligned_ptr.align_offset(std::mem::align_of::<DisplayModePolicy>());
        let policy_ptr = unsafe { aligned_ptr.add(offset) }.cast::<DisplayModePolicy>();
        let mut mask = MaybeUninit::<u32>::uninit();
        let in_overlap_rc = unsafe {
            narwhal_pure_core_display_mode_lookup(
                policy_ptr.cast::<u8>(),
                5,
                policy_ptr,
                mask.as_mut_ptr(),
            )
        };
        assert_eq!(in_overlap_rc, DISPLAY_MODE_ERR_INVALID);

        // Readback with MaybeUninit and overlap rejection.
        let mut mode_id = MaybeUninit::<u32>::uninit();
        let solid = b"SOLID";
        let rb_ok = unsafe {
            narwhal_pure_core_display_mode_from_shading(
                solid.as_ptr(),
                solid.len(),
                0,
                1,
                GHOSTED_XRAY_ALPHA,
                mode_id.as_mut_ptr(),
            )
        };
        assert_eq!(rb_ok, DISPLAY_MODE_OK);
        assert_eq!(unsafe { mode_id.assume_init() }, DISPLAY_MODE_GHOSTED);

        let mut shared = 0u32;
        let rb_overlap = unsafe {
            narwhal_pure_core_display_mode_from_shading(
                (&raw const shared).cast::<u8>(),
                4,
                0,
                0,
                1.0,
                &raw mut shared,
            )
        };
        assert_eq!(rb_overlap, DISPLAY_MODE_ERR_INVALID);

        // Non-finite alpha rejected.
        let rb_nan = unsafe {
            narwhal_pure_core_display_mode_from_shading(
                solid.as_ptr(),
                solid.len(),
                0,
                1,
                f64::NAN,
                mode_id.as_mut_ptr(),
            )
        };
        assert_eq!(rb_nan, DISPLAY_MODE_ERR_INVALID);

        // Shortcut lookup with MaybeUninit.
        let mut sc_policy = MaybeUninit::<DisplayModePolicy>::uninit();
        let sc_rc =
            unsafe { narwhal_pure_core_display_mode_by_shortcut(b'g', sc_policy.as_mut_ptr()) };
        assert_eq!(sc_rc, DISPLAY_MODE_OK);
        assert_eq!(
            unsafe { sc_policy.assume_init() },
            POLICIES[DISPLAY_MODE_GHOSTED as usize]
        );
    }
}
