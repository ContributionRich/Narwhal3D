//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Deterministic viewport display-mode policy and lookup for `SetDisplayMode`.
//!
//! Owns the canonical shortcut display-mode catalog (`Wireframe`, `Shaded`,
//! `Rendered`, `Ghosted`, `X-Ray`), unbuilt reference display-mode names
//! (`Technical`, `Artistic`, `Pen`, `Arctic`, `Raytraced`, `Monochrome`),
//! shading/overlay parameters, case-insensitive lookup, shortcut resolution,
//! and Blender viewport shading readback classification.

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
