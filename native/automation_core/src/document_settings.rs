//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure policy, unit canonicalization, tolerance bounds, scaling-factor math,
//! approval-card summary, and receipt verification for `document_settings`.
//!
//! OURS:
//! - Only the 24 fixed-scale `UnitSystem` members from `numparse.rs` /
//!   `units.py` are accepted as target unit systems here; `None` and `Unset` are
//!   refused as non-unit placeholders (`non_unit_placeholder`) and `CustomUnits`
//!   is refused (`custom_units_unsupported`) because runtime custom scales require
//!   a separate meters-per-custom-unit definition that is never guessed.
//! - Changing `unit_system` requires an explicit boolean `scale_geometry`
//!   (`scale_geometry_required_on_unit_change`), and specifying
//!   `scale_geometry` without `unit_system` is refused
//!   (`scale_geometry_requires_unit_system`).
//! - When `unit_system` changes with `scale_geometry=true`, physical scale
//!   preservation converts lengths and scales `absolute_tolerance` by
//!   `from_mm / to_mm` unless an explicit new `absolute_tolerance` is provided,
//!   matching the application's own `Units` / `set_unit_system` behavior.
//! - Sane document-level tolerance bounds:
//!   - `absolute_tolerance`: `[1e-12, 1e6]` in document model units
//!   - `angle_tolerance_degrees`: `[1e-6, 90.0]` degrees
//!   - `relative_tolerance`: `[1e-9, 1.0]` dimensionless ratio

use crate::modeling::{Action, Context};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Millimetres per unit for every fixed-scale unit system, keyed by canonical
/// `UnitSystem` member name (matches `native/pure_core/src/numparse.rs`).
pub const UNIT_SCALE_MM: [(&str, f64); 24] = [
    ("Angstroms", 1e-7),
    ("Nanometers", 1e-6),
    ("Microns", 1e-3),
    ("Millimeters", 1.0),
    ("Centimeters", 10.0),
    ("Decimeters", 100.0),
    ("Meters", 1000.0),
    ("Dekameters", 10_000.0),
    ("Hectometers", 100_000.0),
    ("Kilometers", 1_000_000.0),
    ("Megameters", 1_000_000_000.0),
    ("Gigameters", 1_000_000_000_000.0),
    ("Microinches", 25.4e-6),
    ("Mils", 25.4e-3),
    ("Inches", 25.4),
    ("Feet", 304.8),
    ("Yards", 914.4),
    ("Miles", 1_609_344.0),
    ("PrinterPoints", 25.4 / 72.0),
    ("PrinterPicas", 25.4 / 12.0),
    ("NauticalMiles", 1_852_000.0),
    ("AstronomicalUnits", 1.495978707e11),
    ("LightYears", 9.4607304725808e15),
    ("Parsecs", 3.085677581491367e16),
];

/// OURS: Document-level tolerance admission bounds.
pub const MIN_ABSOLUTE_TOLERANCE: f64 = 1e-12;
pub const MAX_ABSOLUTE_TOLERANCE: f64 = 1e6;
pub const MIN_ANGLE_TOLERANCE_DEG: f64 = 1e-6;
pub const MAX_ANGLE_TOLERANCE_DEG: f64 = 90.0;
pub const MIN_RELATIVE_TOLERANCE: f64 = 1e-9;
pub const MAX_RELATIVE_TOLERANCE: f64 = 1.0;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CurrentDocumentSettings {
    pub unit_system: String,
    pub absolute_tolerance: f64,
    pub angle_tolerance_degrees: f64,
    pub relative_tolerance: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct DocumentSettingsPlan {
    pub current_unit_system: String,
    pub target_unit_system: String,
    pub unit_changed: bool,
    pub scale_geometry: Option<bool>,
    pub will_scale_geometry: bool,
    pub scale_factor: f64,
    pub expected_absolute_tolerance: f64,
    pub expected_angle_tolerance_degrees: f64,
    pub expected_relative_tolerance: f64,
    pub any_change: bool,
    pub approval_lines: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct DocumentSettingsSummary {
    pub op: String,
    pub current_units: String,
    pub target_units: String,
    pub unit_changed: bool,
    pub scale_geometry: Option<bool>,
    pub will_scale_geometry: bool,
    pub scale_factor: Option<f64>,
    pub absolute_tolerance: Option<f64>,
    pub expected_absolute_tolerance: f64,
    pub angle_tolerance_degrees: Option<f64>,
    pub relative_tolerance: Option<f64>,
    pub summary: String,
    pub lines: Vec<String>,
}

/// True when `name` is one of the 24 exact fixed-scale `UnitSystem` members.
pub fn fixed_scale_unit(name: &str) -> bool {
    UNIT_SCALE_MM.iter().any(|(unit, _)| *unit == name)
}

/// Canonicalize a target unit system name or accepted standard unit alias.
///
/// Refuses non-unit placeholders (`None`/`Unset`), runtime custom units
/// (`CustomUnits`), control characters, empty strings, and unknown units by
/// distinct static error codes.
pub fn canonical_unit_system(raw: &str) -> Result<&'static str, &'static str> {
    if raw.chars().any(char::is_control) {
        return Err("unknown_unit_system");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("unknown_unit_system");
    }
    match trimmed {
        "\"" => return Ok("Inches"),
        "'" => return Ok("Feet"),
        _ => {}
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "none" | "unset") {
        return Err("non_unit_placeholder");
    }
    if matches!(lower.as_str(), "customunits" | "custom_units" | "custom") {
        return Err("custom_units_unsupported");
    }
    for (canonical, _) in UNIT_SCALE_MM {
        if canonical.eq_ignore_ascii_case(&lower) {
            return Ok(canonical);
        }
    }
    match lower.as_str() {
        "angstrom" => Ok("Angstroms"),
        "nanometer" | "nm" => Ok("Nanometers"),
        "mic" | "micron" | "micrometer" | "micrometers" | "um" => Ok("Microns"),
        "mm" | "millimeter" | "millimetre" | "millimetres" => Ok("Millimeters"),
        "c" | "cm" | "centimeter" | "centimetre" | "centimetres" => Ok("Centimeters"),
        "dm" | "decimeter" | "decimetre" | "decimetres" => Ok("Decimeters"),
        "m" | "meter" | "metre" | "metres" => Ok("Meters"),
        "dam" | "dekameter" | "decameter" | "decameters" => Ok("Dekameters"),
        "hm" | "hectometer" | "hectometre" | "hectometres" => Ok("Hectometers"),
        "km" | "kilometer" | "kilometre" | "kilometres" => Ok("Kilometers"),
        "megameter" | "megametre" | "megametres" => Ok("Megameters"),
        "gigameter" | "gigametre" | "gigametres" => Ok("Gigameters"),
        "microinch" => Ok("Microinches"),
        "mil" => Ok("Mils"),
        "in" | "inch" => Ok("Inches"),
        "ft" | "foot" | "feet" => Ok("Feet"),
        "yd" | "yard" => Ok("Yards"),
        "mi" | "mile" => Ok("Miles"),
        "printerpoint" | "printer point" | "printer points" | "printerspoint"
        | "printerspoints" => Ok("PrinterPoints"),
        "printerpica" | "printer pica" | "printer picas" | "printerspica" | "printerspicas" => {
            Ok("PrinterPicas")
        }
        "nauticalmile" | "nautical mile" | "nautical miles" => Ok("NauticalMiles"),
        "au" | "astronomicalunit" | "astronomical unit" | "astronomical units" => {
            Ok("AstronomicalUnits")
        }
        "ly" | "lightyear" | "light year" | "light years" => Ok("LightYears"),
        "pc" | "parsec" => Ok("Parsecs"),
        _ => Err("unknown_unit_system"),
    }
}

fn fixed_unit_mm(canonical_name: &str) -> Option<f64> {
    UNIT_SCALE_MM
        .iter()
        .find(|(unit, _)| *unit == canonical_name)
        .map(|(_, mm)| *mm)
}

/// Physical scaling factor `from_mm / to_mm` preserving object size across fixed units.
pub fn scale_factor(from_unit: &str, to_unit: &str) -> Result<f64, &'static str> {
    let from_canon = canonical_unit_system(from_unit)
        .map_err(|_| "current_unit_scale_unavailable_for_scaling")?;
    let to_canon = canonical_unit_system(to_unit)?;
    let from_mm = fixed_unit_mm(from_canon).ok_or("current_unit_scale_unavailable_for_scaling")?;
    let to_mm = fixed_unit_mm(to_canon).ok_or("unit_scale_unavailable")?;
    let factor = from_mm / to_mm;
    if !factor.is_finite() || factor <= 0.0 {
        return Err("unit_scale_unavailable");
    }
    Ok(factor)
}

pub fn validate_absolute_tolerance(value: f64) -> Result<f64, &'static str> {
    if !value.is_finite() || !(MIN_ABSOLUTE_TOLERANCE..=MAX_ABSOLUTE_TOLERANCE).contains(&value) {
        return Err("invalid_absolute_tolerance");
    }
    Ok(value)
}

pub fn validate_angle_tolerance_degrees(value: f64) -> Result<f64, &'static str> {
    if !value.is_finite() || !(MIN_ANGLE_TOLERANCE_DEG..=MAX_ANGLE_TOLERANCE_DEG).contains(&value) {
        return Err("invalid_angle_tolerance");
    }
    Ok(value)
}

pub fn validate_relative_tolerance(value: f64) -> Result<f64, &'static str> {
    if !value.is_finite() || !(MIN_RELATIVE_TOLERANCE..=MAX_RELATIVE_TOLERANCE).contains(&value) {
        return Err("invalid_relative_tolerance");
    }
    Ok(value)
}

/// Validate `Action::DocumentSettings` payload invariants independently of live document state.
pub fn validate_action_fields(
    unit_system: Option<&str>,
    scale_geometry: Option<bool>,
    absolute_tolerance: Option<f64>,
    angle_tolerance_degrees: Option<f64>,
    relative_tolerance: Option<f64>,
) -> Result<(), &'static str> {
    if unit_system.is_none()
        && absolute_tolerance.is_none()
        && angle_tolerance_degrees.is_none()
        && relative_tolerance.is_none()
    {
        return if scale_geometry.is_some() {
            Err("scale_geometry_requires_unit_system")
        } else {
            Err("empty_document_settings_update")
        };
    }
    if unit_system.is_none() && scale_geometry.is_some() {
        return Err("scale_geometry_requires_unit_system");
    }
    if let Some(raw_unit) = unit_system {
        canonical_unit_system(raw_unit)?;
        if scale_geometry.is_none() {
            return Err("scale_geometry_required_on_unit_change");
        }
    }
    if let Some(v) = absolute_tolerance {
        validate_absolute_tolerance(v)?;
    }
    if let Some(v) = angle_tolerance_degrees {
        validate_angle_tolerance_degrees(v)?;
    }
    if let Some(v) = relative_tolerance {
        validate_relative_tolerance(v)?;
    }
    Ok(())
}

fn format_number(value: f64) -> String {
    let text = format!("{value:.12}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

struct ApprovalFormatInput<'a> {
    current_units: &'a str,
    target_units: &'a str,
    unit_changed: bool,
    scale_geometry: Option<bool>,
    will_scale_geometry: bool,
    scale_factor: f64,
    requested_absolute_tolerance: Option<f64>,
    expected_absolute_tolerance: f64,
    angle_tolerance_degrees: Option<f64>,
    relative_tolerance: Option<f64>,
}

fn format_approval_lines(input: ApprovalFormatInput<'_>) -> (String, Vec<String>) {
    let mut lines = Vec::new();
    let unit_line = if input.unit_changed {
        if input.will_scale_geometry {
            format!(
                "Unit system: {} -> {} (geometry SCALED by {}; exact masters scaled with display proxies)",
                input.current_units,
                input.target_units,
                format_number(input.scale_factor)
            )
        } else {
            format!(
                "Unit system: {} -> {} (geometry NOT scaled; numbers unchanged)",
                input.current_units, input.target_units
            )
        }
    } else if input.scale_geometry.is_some() {
        format!(
            "Unit system: {} (unchanged; geometry not scaled)",
            input.target_units
        )
    } else {
        format!("Unit system: {} (unchanged)", input.current_units)
    };
    lines.push(unit_line);

    if let Some(abs_tol) = input.requested_absolute_tolerance {
        lines.push(format!("Absolute tolerance: {}", format_number(abs_tol)));
    } else if input.will_scale_geometry {
        lines.push(format!(
            "Absolute tolerance: scaled to {} (by {})",
            format_number(input.expected_absolute_tolerance),
            format_number(input.scale_factor)
        ));
    }

    if let Some(angle_deg) = input.angle_tolerance_degrees {
        lines.push(format!(
            "Angle tolerance: {} degrees",
            format_number(angle_deg)
        ));
    }
    if let Some(rel_tol) = input.relative_tolerance {
        lines.push(format!("Relative tolerance: {}", format_number(rel_tol)));
    }

    let summary = if input.unit_changed {
        if input.will_scale_geometry {
            format!(
                "Change units {} -> {} with geometry scaling (x{})",
                input.current_units,
                input.target_units,
                format_number(input.scale_factor)
            )
        } else {
            format!(
                "Change units {} -> {} without geometry scaling",
                input.current_units, input.target_units
            )
        }
    } else {
        "Update document tolerances (units unchanged)".to_string()
    };

    (summary, lines)
}

/// Build an approval-card and impact-report summary from a staged `Action` and `Context`.
pub fn approval_summary(
    action: &Action,
    context: &Context,
) -> Result<Option<DocumentSettingsSummary>, &'static str> {
    let Action::DocumentSettings {
        unit_system,
        scale_geometry,
        absolute_tolerance,
        angle_tolerance_degrees,
        relative_tolerance,
    } = action
    else {
        return Ok(None);
    };

    validate_action_fields(
        unit_system.as_deref(),
        *scale_geometry,
        *absolute_tolerance,
        *angle_tolerance_degrees,
        *relative_tolerance,
    )?;
    validate_absolute_tolerance(context.tolerance)?;

    let current_units = canonical_unit_system(&context.units)
        .unwrap_or(context.units.as_str())
        .to_string();
    let target_units = match unit_system.as_deref() {
        Some(raw) => canonical_unit_system(raw)?.to_string(),
        None => current_units.clone(),
    };
    let unit_changed = target_units != current_units;
    let will_scale_geometry = unit_changed && *scale_geometry == Some(true);
    let computed_factor = if will_scale_geometry {
        Some(scale_factor(&context.units, &target_units)?)
    } else {
        None
    };
    let effective_factor = computed_factor.unwrap_or(1.0);
    let expected_absolute_tolerance = match absolute_tolerance {
        Some(v) => validate_absolute_tolerance(*v)?,
        None if will_scale_geometry => {
            validate_absolute_tolerance(context.tolerance * effective_factor)?
        }
        None => context.tolerance,
    };

    let (summary, lines) = format_approval_lines(ApprovalFormatInput {
        current_units: &current_units,
        target_units: &target_units,
        unit_changed,
        scale_geometry: *scale_geometry,
        will_scale_geometry,
        scale_factor: effective_factor,
        requested_absolute_tolerance: *absolute_tolerance,
        expected_absolute_tolerance,
        angle_tolerance_degrees: *angle_tolerance_degrees,
        relative_tolerance: *relative_tolerance,
    });

    Ok(Some(DocumentSettingsSummary {
        op: "document_settings".to_string(),
        current_units,
        target_units,
        unit_changed,
        scale_geometry: *scale_geometry,
        will_scale_geometry,
        scale_factor: computed_factor,
        absolute_tolerance: *absolute_tolerance,
        expected_absolute_tolerance,
        angle_tolerance_degrees: *angle_tolerance_degrees,
        relative_tolerance: *relative_tolerance,
        summary,
        lines,
    }))
}

/// Plan the exact target document settings and scaling factor from live host state.
pub fn plan_settings(
    action: &Action,
    current: &CurrentDocumentSettings,
) -> Result<DocumentSettingsPlan, &'static str> {
    let Action::DocumentSettings {
        unit_system,
        scale_geometry,
        absolute_tolerance,
        angle_tolerance_degrees,
        relative_tolerance,
    } = action
    else {
        return Err("invalid_modeling_step");
    };

    validate_action_fields(
        unit_system.as_deref(),
        *scale_geometry,
        *absolute_tolerance,
        *angle_tolerance_degrees,
        *relative_tolerance,
    )?;
    validate_absolute_tolerance(current.absolute_tolerance)?;
    validate_angle_tolerance_degrees(current.angle_tolerance_degrees)?;
    validate_relative_tolerance(current.relative_tolerance)?;

    let current_unit_trimmed = current.unit_system.trim();
    if current_unit_trimmed.is_empty() || current_unit_trimmed.chars().any(char::is_control) {
        return Err("modeling_context_unavailable");
    }
    let current_unit_system = canonical_unit_system(current_unit_trimmed)
        .unwrap_or(current_unit_trimmed)
        .to_string();
    let target_unit_system = match unit_system.as_deref() {
        Some(raw) => canonical_unit_system(raw)?.to_string(),
        None => current_unit_system.clone(),
    };
    let unit_changed = target_unit_system != current_unit_system;
    let will_scale_geometry = unit_changed && *scale_geometry == Some(true);
    let factor = if will_scale_geometry {
        scale_factor(&current_unit_system, &target_unit_system)?
    } else {
        1.0
    };
    let expected_absolute_tolerance = match absolute_tolerance {
        Some(v) => validate_absolute_tolerance(*v)?,
        None if will_scale_geometry => {
            validate_absolute_tolerance(current.absolute_tolerance * factor)?
        }
        None => current.absolute_tolerance,
    };
    let expected_angle_tolerance_degrees = match angle_tolerance_degrees {
        Some(v) => validate_angle_tolerance_degrees(*v)?,
        None => current.angle_tolerance_degrees,
    };
    let expected_relative_tolerance = match relative_tolerance {
        Some(v) => validate_relative_tolerance(*v)?,
        None => current.relative_tolerance,
    };
    let any_change = unit_changed
        || expected_absolute_tolerance != current.absolute_tolerance
        || expected_angle_tolerance_degrees != current.angle_tolerance_degrees
        || expected_relative_tolerance != current.relative_tolerance;

    let (_summary, approval_lines) = format_approval_lines(ApprovalFormatInput {
        current_units: &current_unit_system,
        target_units: &target_unit_system,
        unit_changed,
        scale_geometry: *scale_geometry,
        will_scale_geometry,
        scale_factor: factor,
        requested_absolute_tolerance: *absolute_tolerance,
        expected_absolute_tolerance,
        angle_tolerance_degrees: *angle_tolerance_degrees,
        relative_tolerance: *relative_tolerance,
    });

    Ok(DocumentSettingsPlan {
        current_unit_system,
        target_unit_system,
        unit_changed,
        scale_geometry: *scale_geometry,
        will_scale_geometry,
        scale_factor: factor,
        expected_absolute_tolerance,
        expected_angle_tolerance_degrees,
        expected_relative_tolerance,
        any_change,
        approval_lines,
    })
}

pub(crate) fn approx_eq(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= expected.abs() * 1e-11
}

/// Context-independent host receipt validation shared by `Batch::check_output` and `check_receipt`.
pub fn check_receipt_fields(
    step_id: &str,
    action: &Action,
    output: &Value,
) -> Result<(), &'static str> {
    let Action::DocumentSettings {
        unit_system,
        scale_geometry,
        absolute_tolerance,
        angle_tolerance_degrees,
        relative_tolerance,
    } = action
    else {
        return Err("modeling_receipt_invalid");
    };
    if output["applied"] != true || output["objects"] != serde_json::json!([]) {
        return Err("modeling_receipt_invalid");
    }
    let ds = &output["document_settings"];
    if !ds.is_object() || ds["step"].as_str() != Some(step_id) {
        return Err("modeling_document_settings_unverified");
    }
    let actual_units = ds["unit_system"]
        .as_str()
        .ok_or("modeling_document_settings_unverified")?;
    if actual_units.is_empty()
        || actual_units.len() > 64
        || actual_units.chars().any(char::is_control)
    {
        return Err("modeling_document_settings_unverified");
    }
    if let Some(requested_unit) = unit_system {
        let canon_expected = canonical_unit_system(requested_unit)?;
        if actual_units != canon_expected {
            return Err("modeling_document_settings_unverified");
        }
    }
    let actual_scale_opt = match &ds["scale_geometry"] {
        Value::Bool(b) => Some(*b),
        Value::Null => None,
        _ => return Err("modeling_document_settings_unverified"),
    };
    if actual_scale_opt != *scale_geometry {
        return Err("modeling_document_settings_unverified");
    }
    let geometry_scaled = ds["geometry_scaled"]
        .as_bool()
        .ok_or("modeling_document_settings_unverified")?;
    let unit_changed = ds["unit_changed"]
        .as_bool()
        .ok_or("modeling_document_settings_unverified")?;
    if (unit_system.is_none() && unit_changed)
        || geometry_scaled != (unit_changed && *scale_geometry == Some(true))
    {
        return Err("modeling_document_settings_unverified");
    }
    let factor = ds["scale_factor"]
        .as_f64()
        .ok_or("modeling_document_settings_unverified")?;
    if !factor.is_finite() || factor <= 0.0 || (!geometry_scaled && !approx_eq(factor, 1.0)) {
        return Err("modeling_document_settings_unverified");
    }
    let scaled_objects = ds["scaled_object_count"]
        .as_u64()
        .ok_or("modeling_document_settings_unverified")?;
    let scaled_masters = ds["scaled_master_count"]
        .as_u64()
        .ok_or("modeling_document_settings_unverified")?;
    if !geometry_scaled && (scaled_objects != 0 || scaled_masters != 0) {
        return Err("modeling_document_settings_unverified");
    }
    let actual_abs = ds["absolute_tolerance"]
        .as_f64()
        .ok_or("modeling_document_settings_unverified")?;
    validate_absolute_tolerance(actual_abs).map_err(|_| "modeling_document_settings_unverified")?;
    if let Some(expected_abs) = absolute_tolerance
        && !approx_eq(actual_abs, *expected_abs)
    {
        return Err("modeling_document_settings_unverified");
    }
    let actual_angle = ds["angle_tolerance_degrees"]
        .as_f64()
        .ok_or("modeling_document_settings_unverified")?;
    validate_angle_tolerance_degrees(actual_angle)
        .map_err(|_| "modeling_document_settings_unverified")?;
    if let Some(expected_angle) = angle_tolerance_degrees
        && !approx_eq(actual_angle, *expected_angle)
    {
        return Err("modeling_document_settings_unverified");
    }
    let actual_rel = ds["relative_tolerance"]
        .as_f64()
        .ok_or("modeling_document_settings_unverified")?;
    validate_relative_tolerance(actual_rel).map_err(|_| "modeling_document_settings_unverified")?;
    if let Some(expected_rel) = relative_tolerance
        && !approx_eq(actual_rel, *expected_rel)
    {
        return Err("modeling_document_settings_unverified");
    }
    Ok(())
}

/// Verify the host execution receipt for an approved `Action::DocumentSettings` step
/// against the staged `Context`.
pub fn check_receipt(
    step_id: &str,
    action: &Action,
    output: &Value,
    context: &Context,
) -> Result<(), &'static str> {
    check_receipt_fields(step_id, action, output)?;
    let Action::DocumentSettings {
        absolute_tolerance, ..
    } = action
    else {
        return Err("modeling_receipt_invalid");
    };
    let summary =
        approval_summary(action, context)?.ok_or("modeling_document_settings_unverified")?;
    let ds = &output["document_settings"];
    if ds["unit_system"].as_str() != Some(summary.target_units.as_str())
        || ds["unit_changed"].as_bool() != Some(summary.unit_changed)
    {
        return Err("modeling_document_settings_unverified");
    }
    let actual_factor = ds["scale_factor"]
        .as_f64()
        .ok_or("modeling_document_settings_unverified")?;
    let expected_factor = summary.scale_factor.unwrap_or(1.0);
    if !approx_eq(actual_factor, expected_factor) {
        return Err("modeling_document_settings_unverified");
    }
    let actual_abs = ds["absolute_tolerance"]
        .as_f64()
        .ok_or("modeling_document_settings_unverified")?;
    if absolute_tolerance.is_none() && !approx_eq(actual_abs, summary.expected_absolute_tolerance) {
        return Err("modeling_document_settings_unverified");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_context(units: &str, tolerance: f64) -> Context {
        Context {
            document_session: "doc-1".to_string(),
            fingerprint: "a".repeat(64),
            units: units.to_string(),
            tolerance,
            command_idle: true,
            undo_ready: true,
            layer_available: true,
            undo_top_serial: 0,
        }
    }

    #[test]
    fn unit_table_matches_all_24_fixed_units_and_refuses_placeholders_and_unknown() {
        for (name, _) in UNIT_SCALE_MM {
            assert!(fixed_scale_unit(name));
            assert_eq!(canonical_unit_system(name), Ok(name));
            assert_eq!(canonical_unit_system(&name.to_ascii_lowercase()), Ok(name));
        }
        assert_eq!(canonical_unit_system("mm"), Ok("Millimeters"));
        assert_eq!(canonical_unit_system("inches"), Ok("Inches"));
        assert_eq!(canonical_unit_system("PrintersPoints"), Ok("PrinterPoints"));
        assert_eq!(canonical_unit_system("PrintersPicas"), Ok("PrinterPicas"));
        assert_eq!(canonical_unit_system("None"), Err("non_unit_placeholder"));
        assert_eq!(canonical_unit_system("Unset"), Err("non_unit_placeholder"));
        assert_eq!(
            canonical_unit_system("CustomUnits"),
            Err("custom_units_unsupported")
        );
        assert_eq!(
            canonical_unit_system("Furlongs"),
            Err("unknown_unit_system")
        );
        assert_eq!(canonical_unit_system(""), Err("unknown_unit_system"));
        assert_eq!(canonical_unit_system("mm\n"), Err("unknown_unit_system"));
    }

    #[test]
    fn out_of_range_tolerances_are_refused_by_name() {
        for bad in [
            0.0,
            -0.01,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1e-13,
            1e7,
        ] {
            assert_eq!(
                validate_action_fields(None, None, Some(bad), None, None),
                Err("invalid_absolute_tolerance")
            );
        }
        for bad in [
            0.0,
            -1.0,
            f64::NAN,
            f64::INFINITY,
            1e-7,
            90.001,
            180.0,
            360.0,
        ] {
            assert_eq!(
                validate_action_fields(None, None, None, Some(bad), None),
                Err("invalid_angle_tolerance")
            );
        }
        for bad in [0.0, -0.01, f64::NAN, f64::INFINITY, 1e-10, 1.01, 2.0] {
            assert_eq!(
                validate_action_fields(None, None, None, None, Some(bad)),
                Err("invalid_relative_tolerance")
            );
        }
    }

    #[test]
    fn scale_geometry_is_required_when_unit_system_is_specified() {
        assert_eq!(
            validate_action_fields(Some("Inches"), None, None, None, None),
            Err("scale_geometry_required_on_unit_change")
        );
        assert_eq!(
            validate_action_fields(None, Some(true), Some(0.001), None, None),
            Err("scale_geometry_requires_unit_system")
        );
        assert_eq!(
            validate_action_fields(None, None, None, None, None),
            Err("empty_document_settings_update")
        );
        assert_eq!(
            validate_action_fields(Some("Inches"), Some(true), None, None, None),
            Ok(())
        );
        assert_eq!(
            validate_action_fields(Some("Inches"), Some(false), None, None, None),
            Ok(())
        );
    }

    #[test]
    fn scale_factor_and_approval_summary_cover_scaled_and_unscaled_transitions() {
        let factor = scale_factor("Millimeters", "Inches").expect("mm->in factor");
        assert!((factor - (1.0 / 25.4)).abs() < 1e-12);

        let scaled_action = Action::DocumentSettings {
            unit_system: Some("Inches".to_string()),
            scale_geometry: Some(true),
            absolute_tolerance: None,
            angle_tolerance_degrees: Some(0.5),
            relative_tolerance: None,
        };
        let ctx = sample_context("Millimeters", 0.01);
        let summary = approval_summary(&scaled_action, &ctx)
            .expect("valid summary")
            .expect("some summary");
        assert!(summary.unit_changed);
        assert!(summary.will_scale_geometry);
        assert!(summary.lines.iter().any(|l| l.contains("SCALED")));
        assert!((summary.expected_absolute_tolerance - (0.01 / 25.4)).abs() < 1e-12);

        let unscaled_action = Action::DocumentSettings {
            unit_system: Some("Inches".to_string()),
            scale_geometry: Some(false),
            absolute_tolerance: Some(0.001),
            angle_tolerance_degrees: None,
            relative_tolerance: Some(0.005),
        };
        let unscaled_summary = approval_summary(&unscaled_action, &ctx)
            .expect("valid summary")
            .expect("some summary");
        assert!(unscaled_summary.unit_changed);
        assert!(!unscaled_summary.will_scale_geometry);
        assert!(
            unscaled_summary
                .lines
                .iter()
                .any(|l| l.contains("NOT scaled"))
        );
        assert!((unscaled_summary.expected_absolute_tolerance - 0.001).abs() < 1e-12);
    }
}
