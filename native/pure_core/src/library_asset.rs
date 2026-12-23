//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Library asset decisions: where an inserted asset lands and at what size, which
//! objects of a document an asset copy keeps, and how each copied object records its
//! exact geometry.
//!
//! OURS: the base point is the bottom centre of the asset's world-XY bounding box, and
//! the asset is scaled into the document's units BEFORE that point goes on the frame.
//! The host reads the exact boxes, copies the geometry and applies the two similarities
//! (`scale(factor)`, then `placement`); it decides none of the numbers.
//!
//! Unit factors agree with openNURBS' `ON::UnitScale`, which the 3dm readers use.

use crate::numparse::UNIT_SYSTEM_MM;
use crate::units_layer_states::validate_custom_unit_scale;
use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;

pub const OK: i32 = 0;
/// The asset's bounding box is not finite, or is inside out.
pub const ERR_BOX: i32 = 1;
/// A unit system is unset, unknown or has a corrupt custom scale.
pub const ERR_UNITS: i32 = 2;
/// The insertion point or plane is not finite, or its axes span no plane.
pub const ERR_FRAME: i32 = 3;
/// Nothing of the source document is kept.
pub const ERR_NOTHING_KEPT: i32 = 4;
/// Invalid pointers, sizes, flags or text.
pub const ERR_PROTOCOL: i32 = -1;

/// The object holds an exact master shape.
pub const HAS_MASTER: u8 = 1;
/// The object is stored as an SDK extrusion.
pub const IS_EXTRUSION: u8 = 2;
/// Record the exact master itself as the copy's recipe.
pub const REBASE_RECIPE: u8 = 1;
/// Derive a fresh display proxy from the exact master first.
pub const REBUILD_PROXY: u8 = 2;

const ID_BYTES: usize = 16;
const MAX_OBJECTS: usize = 1 << 24;
const MAX_UNIT_BYTES: usize = 64;
/// Sine of the smallest accepted angle between the frame's two axes.
const MIN_AXIS_SINE: f64 = 1e-12;

type Vec3 = [f64; 3];

/// Two similarities: scale by `factor` about the world origin, then `placement`
/// (the first three rows of a 4x4 matrix), which puts `base` on the frame's origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Insertion {
    pub factor: f64,
    pub base: Vec3,
    pub placement: [[f64; 4]; 3],
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(v: Vec3) -> Option<Vec3> {
    let length = dot(v, v).sqrt();
    (length.is_finite() && length > 0.0).then(|| v.map(|c| c / length))
}

/// Millimetres per unit; `Some(None)` for a document without a physical unit.
///
/// `UNIT_SYSTEM_MM` is not used for the pica and the three astronomical units: its
/// values for them (25.4 / 12, and metres instead of millimetres) disagree with
/// openNURBS, so an asset would change size by 2 or 1000.
fn millimetres(name: &str, custom_metres: Option<f64>) -> Option<Option<f64>> {
    Some(Some(match name {
        "None" => return Some(None),
        "CustomUnits" => match custom_metres {
            None => return Some(None),
            Some(metres) => validate_custom_unit_scale(metres)?,
        },
        "PrinterPicas" => 25.4 / 6.0,
        "AstronomicalUnits" => 1.4959787e14,
        "LightYears" => 9.4607304725808e18,
        "Parsecs" => 3.08567758e19,
        _ => UNIT_SYSTEM_MM.iter().find(|(known, _)| *known == name)?.1,
    }))
}

/// Destination units per source unit. A document without a physical unit (`None`, or
/// custom units that carry no scale) is taken 1:1, as openNURBS does.
pub fn unit_factor(
    from: &str,
    from_custom_metres: Option<f64>,
    to: &str,
    to_custom_metres: Option<f64>,
) -> Option<f64> {
    let from = millimetres(from, from_custom_metres)?;
    let to = millimetres(to, to_custom_metres)?;
    let factor = match (from, to) {
        (Some(from), Some(to)) => from / to,
        _ => 1.0,
    };
    (factor.is_finite() && factor > 0.0).then_some(factor)
}

/// Place the asset box `[min, max]` scaled by `factor` on the frame `origin`, `x`, `y`.
/// The axes need not be unit or square: `x` keeps its direction and `y` is squared to it.
pub fn plan_insertion(
    bounds: [Vec3; 2],
    factor: f64,
    origin: Vec3,
    x: Vec3,
    y: Vec3,
) -> Result<Insertion, i32> {
    let [low, high] = bounds;
    if !(0..3).all(|k| low[k].is_finite() && high[k].is_finite() && low[k] <= high[k]) {
        return Err(ERR_BOX);
    }
    if !(factor.is_finite() && factor > 0.0) {
        return Err(ERR_UNITS);
    }
    let base = [
        (low[0] + high[0]) * 0.5 * factor,
        (low[1] + high[1]) * 0.5 * factor,
        low[2] * factor,
    ];
    if !base.iter().all(|c| c.is_finite()) {
        return Err(ERR_BOX);
    }
    let x = unit(x).ok_or(ERR_FRAME)?;
    let y = unit(y).ok_or(ERR_FRAME)?;
    let along = dot(x, y);
    let square = [0, 1, 2].map(|k| y[k] - along * x[k]);
    if dot(square, square).sqrt() <= MIN_AXIS_SINE {
        return Err(ERR_FRAME);
    }
    let y = unit(square).ok_or(ERR_FRAME)?;
    let z = [
        x[1] * y[2] - x[2] * y[1],
        x[2] * y[0] - x[0] * y[2],
        x[0] * y[1] - x[1] * y[0],
    ];
    let placement = [0, 1, 2].map(|k| {
        let row = [x[k], y[k], z[k]];
        [row[0], row[1], row[2], origin[k] - dot(row, base)]
    });
    if !placement.iter().flatten().all(|c| c.is_finite()) {
        return Err(ERR_FRAME);
    }
    Ok(Insertion {
        factor,
        base,
        placement,
    })
}

/// Which `objects` an asset copy keeps: the selected ones, or all when no selection is
/// given. An asset without objects is refused.
pub fn plan_subset(
    objects: &[[u8; ID_BYTES]],
    selected: Option<&[[u8; ID_BYTES]]>,
) -> Result<Vec<bool>, i32> {
    let keep: Vec<bool> = match selected {
        None => vec![true; objects.len()],
        Some(selected) => {
            let mut wanted = selected.to_vec();
            wanted.sort_unstable();
            objects
                .iter()
                .map(|id| wanted.binary_search(id).is_ok())
                .collect()
        }
    };
    if keep.contains(&true) {
        Ok(keep)
    } else {
        Err(ERR_NOTHING_KEPT)
    }
}

/// How a copied object becomes an independent exact snapshot. Every master-backed copy
/// records the master itself, because its source history need not replay; an extrusion
/// also gets a proxy derived from the master, which avoids a fragile coincident-surface
/// proof of the SDK's own expansion. `None` for unknown flags.
pub fn snapshot_actions(flags: u8) -> Option<u8> {
    if flags & !(HAS_MASTER | IS_EXTRUSION) != 0 {
        return None;
    }
    Some(match (flags & HAS_MASTER != 0, flags & IS_EXTRUSION != 0) {
        (false, _) => 0,
        (true, false) => REBASE_RECIPE,
        (true, true) => REBASE_RECIPE | REBUILD_PROXY,
    })
}

fn overlap<A, B>(a: *const A, a_len: usize, b: *const B, b_len: usize) -> bool {
    // Both spans were admitted by `raw_span_is_valid`, so neither end can wrap.
    let (a0, b0) = (a as usize, b as usize);
    a_len != 0 && b_len != 0 && a0 < b0 + b_len * size_of::<B>() && b0 < a0 + a_len * size_of::<A>()
}

unsafe fn unit_name<'a>(text: *const u8, len: usize) -> Option<&'a str> {
    if len > MAX_UNIT_BYTES {
        return None;
    }
    std::str::from_utf8(unsafe { checked_slice(text, len) }?).ok()
}

/// Plan one insertion. `bounds` is `min.xyz, max.xyz`; `frame` is `origin, x axis,
/// y axis`; `custom_metres` is the source's and the destination's metres per custom unit,
/// NaN when absent. Writes `factor, base.xyz` and the placement's first three rows.
/// Returns 0, `ERR_BOX`, `ERR_UNITS`, `ERR_FRAME` or -1; `output` is untouched on error.
///
/// # Safety
/// `bounds`, `custom_metres` and `frame` must reference 6, 2 and 9 readable `f64`; the
/// names must span their byte lengths; `output` must reference 16 writable `f64` that
/// overlap no input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_library_insertion_v1(
    bounds: *const f64,
    from_unit: *const u8,
    from_len: usize,
    to_unit: *const u8,
    to_len: usize,
    custom_metres: *const f64,
    frame: *const f64,
    output: *mut f64,
) -> i32 {
    let (Some(b), Some(custom), Some(f)) = (unsafe {
        (
            checked_slice(bounds, 6),
            checked_slice(custom_metres, 2),
            checked_slice(frame, 9),
        )
    }) else {
        return ERR_PROTOCOL;
    };
    let (Some(from), Some(to)) =
        (unsafe { (unit_name(from_unit, from_len), unit_name(to_unit, to_len)) })
    else {
        return ERR_PROTOCOL;
    };
    let out = output.cast_const();
    if !raw_span_is_valid(out, 16)
        || overlap(bounds, 6, out, 16)
        || overlap(custom_metres, 2, out, 16)
        || overlap(frame, 9, out, 16)
        || overlap(from_unit, from_len, out, 16)
        || overlap(to_unit, to_len, out, 16)
    {
        return ERR_PROTOCOL;
    }
    let metres = |value: f64| (!value.is_nan()).then_some(value);
    let Some(factor) = unit_factor(from, metres(custom[0]), to, metres(custom[1])) else {
        return ERR_UNITS;
    };
    let plan = match plan_insertion(
        [[b[0], b[1], b[2]], [b[3], b[4], b[5]]],
        factor,
        [f[0], f[1], f[2]],
        [f[3], f[4], f[5]],
        [f[6], f[7], f[8]],
    ) {
        Ok(plan) => plan,
        Err(code) => return code,
    };
    let mut packed = [0.0; 16];
    packed[0] = plan.factor;
    packed[1..4].copy_from_slice(&plan.base);
    packed[4..].copy_from_slice(plan.placement.as_flattened());
    unsafe { std::ptr::copy_nonoverlapping(packed.as_ptr(), output, 16) };
    OK
}

/// Mark in `keep` (one byte per object, 0 or 1) the objects an asset copy keeps. Ids are
/// 16 bytes each; `has_selection` 0 keeps every object. Returns 0, `ERR_NOTHING_KEPT` or
/// -1; `keep` is untouched on error.
///
/// # Safety
/// `objects` and `selected` must reference `16 * count` readable bytes and `keep`
/// `object_count` writable bytes that overlap neither.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_library_subset_v1(
    objects: *const u8,
    object_count: usize,
    selected: *const u8,
    selected_count: usize,
    has_selection: u8,
    keep: *mut u8,
) -> i32 {
    if object_count > MAX_OBJECTS || selected_count > MAX_OBJECTS || has_selection > 1 {
        return ERR_PROTOCOL;
    }
    let (object_bytes, selected_bytes) = (object_count * ID_BYTES, selected_count * ID_BYTES);
    let (Some(ids), Some(wanted)) = (unsafe {
        (
            checked_slice(objects, object_bytes),
            checked_slice(selected, selected_bytes),
        )
    }) else {
        return ERR_PROTOCOL;
    };
    let out = keep.cast_const();
    if (object_count != 0 && !raw_span_is_valid(out, object_count))
        || overlap(objects, object_bytes, out, object_count)
        || overlap(selected, selected_bytes, out, object_count)
    {
        return ERR_PROTOCOL;
    }
    let wanted = wanted.as_chunks::<ID_BYTES>().0;
    match plan_subset(
        ids.as_chunks::<ID_BYTES>().0,
        (has_selection == 1).then_some(wanted),
    ) {
        Ok(plan) => {
            for (index, kept) in plan.into_iter().enumerate() {
                unsafe { *keep.add(index) = u8::from(kept) };
            }
            OK
        }
        Err(code) => code,
    }
}

/// `REBASE_RECIPE` / `REBUILD_PROXY` bits for a copied object's `HAS_MASTER` /
/// `IS_EXTRUSION` flags, or -1 for unknown flags.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_library_snapshot_actions_v1(flags: u32) -> i32 {
    u8::try_from(flags)
        .ok()
        .and_then(snapshot_actions)
        .map_or(ERR_PROTOCOL, i32::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    fn close(got: &[f64], want: &[f64]) {
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(want) {
            assert!(
                (g - w).abs() <= 1e-12 * w.abs().max(1.0),
                "{got:?} {want:?}"
            );
        }
    }

    #[test]
    fn unit_factors_match_the_legal_and_astronomical_definitions() {
        // 1 in = 25.4 mm, 1 ft = 12 in, 1 yd = 3 ft, 1 mi = 1760 yd, 1 nmi = 1852 m,
        // 1 pica = 1/6 in, 1 point = 1/72 in; light year = c * 365.25 * 86400 s.
        for (from, to, want) in [
            ("Inches", "Millimeters", 25.4),
            ("Millimeters", "Inches", 1.0 / 25.4),
            ("Feet", "Inches", 12.0),
            ("Miles", "Yards", 1760.0),
            ("Mils", "Inches", 0.001),
            ("Kilometers", "Centimeters", 100_000.0),
            ("NauticalMiles", "Meters", 1852.0),
            ("PrinterPicas", "Inches", 1.0 / 6.0),
            ("PrinterPicas", "PrinterPoints", 12.0),
            ("LightYears", "Meters", 299_792_458.0 * 365.25 * 86_400.0),
            // The values openNURBS uses, captured from ON::UnitScale.
            ("AstronomicalUnits", "Meters", 149_597_870_000.0),
            ("Parsecs", "Meters", 3.085_677_58e16),
        ] {
            let got = unit_factor(from, None, to, None).unwrap();
            assert!((got / want - 1.0).abs() < 1e-15, "{from} {to} {got} {want}");
        }
        assert_eq!(unit_factor("Feet", None, "Feet", None), Some(1.0));
    }

    #[test]
    fn custom_and_missing_units() {
        // A 0.3 m custom unit is 300 mm; two custom documents compare their scales.
        let factor = |a, am, b, bm| unit_factor(a, am, b, bm);
        close(
            &[factor("CustomUnits", Some(0.3), "Millimeters", None).unwrap()],
            &[300.0],
        );
        close(
            &[factor("CustomUnits", Some(0.3), "CustomUnits", Some(0.6)).unwrap()],
            &[0.5],
        );
        // No physical size on one side: 1:1.
        assert_eq!(factor("None", None, "Inches", None), Some(1.0));
        assert_eq!(factor("Inches", None, "CustomUnits", None), Some(1.0));
        // A fixed unit ignores a stray custom scale; a corrupt one is refused.
        assert_eq!(
            factor("Meters", Some(7.0), "Millimeters", None),
            Some(1000.0)
        );
        for bad in [0.0, -1.0, f64::INFINITY, 1e12] {
            assert_eq!(factor("CustomUnits", Some(bad), "Inches", None), None);
        }
        assert_eq!(factor("Unset", None, "Inches", None), None);
        assert_eq!(factor("Inches", None, "Furlongs", None), None);
    }

    #[test]
    fn inch_asset_lands_on_a_rotated_millimetre_frame() {
        // Bottom centre (2, 7, 3) in = (50.8, 177.8, 76.2) mm. x = +Y and y = -X after
        // squaring (-3, 1, 0) to x, so q -> (277.8 - q.y, q.x - 30.8, q.z - 66.2).
        let plan = plan_insertion(
            [[-2.0, 4.0, 3.0], [6.0, 10.0, 8.0]],
            25.4,
            [100.0, 20.0, 10.0],
            [0.0, 2.0, 0.0],
            [-3.0, 1.0, 0.0],
        )
        .unwrap();
        assert_eq!(plan.factor, 25.4);
        close(&plan.base, &[50.8, 177.8, 76.2]);
        close(
            plan.placement.as_flattened(),
            &[
                0.0, -1.0, 0.0, 277.8, 1.0, 0.0, 0.0, -30.8, 0.0, 0.0, 1.0, -66.2,
            ],
        );
    }

    #[test]
    fn unscaled_asset_lands_on_a_vertical_frame() {
        // x = (0.6, 0.8, 0), y = +Z, z = x cross y = (0.8, -0.6, 0); base (1, 2, 3)
        // rotates to (3, -1, 2), so the shift is (10, 20, 30) - (3, -1, 2).
        let plan = plan_insertion(
            [[0.0, 0.0, 3.0], [2.0, 4.0, 9.0]],
            1.0,
            [10.0, 20.0, 30.0],
            [3.0, 4.0, 0.0],
            [0.0, 0.0, 5.0],
        )
        .unwrap();
        close(
            plan.placement.as_flattened(),
            &[
                0.6, 0.0, 0.8, 7.0, 0.8, 0.0, -0.6, 21.0, 0.0, 1.0, 0.0, 28.0,
            ],
        );
    }

    #[test]
    fn unusable_boxes_and_frames_are_refused_by_kind() {
        let good = [[0.0; 3], [1.0; 3]];
        let (o, x, y) = ([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert!(plan_insertion(good, 1.0, o, x, y).is_ok());
        // A flat or single-point asset is fine; an inside-out or endless one is not.
        assert!(plan_insertion([[1.0; 3], [1.0; 3]], 1.0, o, x, y).is_ok());
        for bad in [
            [[1.0; 3], [-1.0; 3]],
            [[0.0; 3], [1.0, 1.0, -1.0]],
            [[f64::NAN; 3], [1.0; 3]],
            [[0.0; 3], [f64::INFINITY; 3]],
        ] {
            assert_eq!(plan_insertion(bad, 1.0, o, x, y), Err(ERR_BOX));
        }
        for factor in [0.0, -1.0, f64::NAN] {
            assert_eq!(plan_insertion(good, factor, o, x, y), Err(ERR_UNITS));
        }
        for (o, x, y) in [
            (o, [0.0; 3], y),
            (o, x, [0.0; 3]),
            (o, x, [-4.0, 0.0, 0.0]),
            (o, x, [1.0, 1e-13, 0.0]),
            ([f64::NAN, 0.0, 0.0], x, y),
            (o, [f64::INFINITY, 0.0, 0.0], y),
        ] {
            assert_eq!(plan_insertion(good, 1.0, o, x, y), Err(ERR_FRAME));
        }
    }

    #[test]
    fn a_subset_keeps_exactly_the_selected_objects() {
        let id = |n: u8| {
            let mut id = [7; 16];
            id[15] = n;
            id
        };
        let objects = [id(4), id(1), id(3), id(2)];
        // Unsorted, repeated and foreign selections.
        assert_eq!(
            plan_subset(&objects, Some(&[id(3), id(9), id(4), id(3)])),
            Ok(vec![true, false, true, false])
        );
        assert_eq!(plan_subset(&objects, None), Ok(vec![true; 4]));
        assert_eq!(plan_subset(&objects, Some(&[])), Err(ERR_NOTHING_KEPT));
        assert_eq!(plan_subset(&objects, Some(&[id(9)])), Err(ERR_NOTHING_KEPT));
        assert_eq!(plan_subset(&[], None), Err(ERR_NOTHING_KEPT));
    }

    #[test]
    fn only_master_backed_copies_are_rebased() {
        let action = |flags| narwhal_pure_core_library_snapshot_actions_v1(flags);
        // plain, master, extrusion without a master, extrusion with one
        assert_eq!([0, 1, 2, 3].map(action), [0, 1, 0, 3]);
        assert_eq!([4, 255, 256, u32::MAX].map(action), [-1; 4]);
    }

    #[test]
    fn insertion_abi_reports_each_refusal_and_leaves_the_output() {
        let bounds = [-2.0, 4.0, 3.0, 6.0, 10.0, 8.0];
        let frame = [100.0, 20.0, 10.0, 0.0, 2.0, 0.0, -3.0, 1.0, 0.0];
        let call = |bounds: *const f64, from: &str, metres: [f64; 2], frame: *const f64| {
            let mut out = [-7.5; 16];
            let code = unsafe {
                narwhal_pure_core_library_insertion_v1(
                    bounds,
                    from.as_ptr(),
                    from.len(),
                    b"Millimeters".as_ptr(),
                    11,
                    metres.as_ptr(),
                    frame,
                    out.as_mut_ptr(),
                )
            };
            assert!(code == OK || out == [-7.5; 16]);
            (code, out)
        };
        let absent = [f64::NAN; 2];
        let (code, out) = call(bounds.as_ptr(), "Inches", absent, frame.as_ptr());
        assert_eq!(code, OK);
        close(
            &out,
            &[
                25.4, 50.8, 177.8, 76.2, 0.0, -1.0, 0.0, 277.8, 1.0, 0.0, 0.0, -30.8, 0.0, 0.0,
                1.0, -66.2,
            ],
        );
        let (code, out) = call(bounds.as_ptr(), "CustomUnits", [0.3, 9.0], frame.as_ptr());
        assert_eq!(code, OK);
        close(&out[..4], &[300.0, 600.0, 2100.0, 900.0]);
        let empty = [1.0, 1.0, 1.0, -1.0, -1.0, -1.0];
        let flat = [0.0; 9];
        for (bounds, from, metres, frame, want) in [
            (empty.as_ptr(), "Inches", absent, frame.as_ptr(), ERR_BOX),
            (bounds.as_ptr(), "Unset", absent, frame.as_ptr(), ERR_UNITS),
            (
                bounds.as_ptr(),
                "CustomUnits",
                [-1.0, 1.0],
                frame.as_ptr(),
                ERR_UNITS,
            ),
            (bounds.as_ptr(), "Inches", absent, flat.as_ptr(), ERR_FRAME),
            (null(), "Inches", absent, frame.as_ptr(), ERR_PROTOCOL),
            (bounds.as_ptr(), "Inches", absent, null(), ERR_PROTOCOL),
        ] {
            assert_eq!(call(bounds, from, metres, frame).0, want);
        }
        let mut shared = [0.0; 25];
        shared[..6].copy_from_slice(&bounds);
        let inside = shared.as_mut_ptr();
        assert_eq!(
            unsafe {
                narwhal_pure_core_library_insertion_v1(
                    inside,
                    b"Feet".as_ptr(),
                    4,
                    b"Feet".as_ptr(),
                    4,
                    absent.as_ptr(),
                    frame.as_ptr(),
                    inside.add(5),
                )
            },
            ERR_PROTOCOL
        );
        assert_eq!(shared[..6], bounds);
    }

    #[test]
    fn subset_abi_marks_objects_and_refuses_bad_spans() {
        let mut objects = [0u8; 48];
        for (index, byte) in objects.iter_mut().enumerate() {
            *byte = (index / 16) as u8;
        }
        let call = |selected: &[u8], has_selection: u8, count: usize| {
            let mut keep = [9u8; 3];
            let code = unsafe {
                narwhal_pure_core_library_subset_v1(
                    objects.as_ptr(),
                    count,
                    selected.as_ptr(),
                    selected.len() / 16,
                    has_selection,
                    keep.as_mut_ptr(),
                )
            };
            (code, keep)
        };
        assert_eq!(call(&objects[32..], 1, 3), (OK, [0, 0, 1]));
        assert_eq!(call(&[], 0, 3), (OK, [1, 1, 1]));
        assert_eq!(call(&[], 1, 3), (ERR_NOTHING_KEPT, [9; 3]));
        assert_eq!(call(&[], 0, 0), (ERR_NOTHING_KEPT, [9; 3]));
        assert_eq!(call(&[], 2, 3), (ERR_PROTOCOL, [9; 3]));
        assert_eq!(call(&[], 0, usize::MAX), (ERR_PROTOCOL, [9; 3]));
        let base = objects.as_mut_ptr();
        let aliased =
            unsafe { narwhal_pure_core_library_subset_v1(base, 3, null(), 0, 0, base.add(47)) };
        assert_eq!(aliased, ERR_PROTOCOL);
    }
}
