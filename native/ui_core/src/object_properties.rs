//! Pure Object Properties value and multi-selection aggregate model (#524).
//!
//! Models Object Properties panel values, source-enum validation, rhino3dm
//! representation capabilities, and multi-selection aggregation independently
//! of Blender and rhino3dm.

use serde_json::{json, Map, Value};

pub const MIXED: &str = "mixed";
pub const UNAVAILABLE: &str = "unavailable";

pub const FIELD_NAMES: [&str; 21] = [
    "type",
    "name",
    "layer",
    "display_color_source",
    "display_color",
    "display_mode",
    "linetype",
    "linetype_source",
    "linetype_scale",
    "print_color_source",
    "print_color",
    "print_width_source",
    "print_width",
    "no_print",
    "hyperlink",
    "cast_shadows",
    "receive_shadows",
    "isocurve_density",
    "show_isocurves",
    "custom_mesh",
    "custom_mesh_settings",
];

pub const DISPLAY_COLOR_SOURCES: [&str; 4] = ["layer", "parent", "material", "custom"];
pub const PRINT_COLOR_SOURCES: [&str; 4] = ["display", "layer", "parent", "custom"];
pub const PRINT_WIDTH_SOURCES: [&str; 4] = ["layer", "default", "parent", "custom"];
pub const LINETYPE_SOURCES: [&str; 3] = ["layer", "parent", "specified"];

pub const RHINO3DM_UNREPRESENTABLE: [&str; 7] = [
    "display_mode",
    "cast_shadows",
    "receive_shadows",
    "isocurve_density",
    "show_isocurves",
    "custom_mesh",
    "custom_mesh_settings",
];

pub const UNREPRESENTABLE_REASON: &str =
    "rhino3dm has no ObjectAttributes field for this object-property setting; \
an adapter must persist it explicitly";

pub const NO_SELECTED_OBJECT_REASON: &str = "no selected object";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capability {
    pub available: bool,
    pub persistent: bool,
    pub reason: String,
}

impl Capability {
    pub fn supported() -> Self {
        Self {
            available: true,
            persistent: true,
            reason: String::new(),
        }
    }

    pub fn unsupported(reason: impl Into<String>) -> Self {
        Self {
            available: false,
            persistent: false,
            reason: reason.into(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "available": self.available,
            "persistent": self.persistent,
            "reason": self.reason,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggregateState {
    Same,
    Mixed,
    Unavailable,
}

impl AggregateState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::Mixed => MIXED,
            Self::Unavailable => UNAVAILABLE,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AggregateValue {
    pub state: AggregateState,
    pub value: Option<Value>,
    pub available: bool,
    pub first_index: Option<usize>,
}

impl AggregateValue {
    pub fn same(value: Value, first_index: usize) -> Self {
        Self {
            state: AggregateState::Same,
            value: Some(value),
            available: true,
            first_index: Some(first_index),
        }
    }

    pub fn mixed() -> Self {
        Self {
            state: AggregateState::Mixed,
            value: None,
            available: true,
            first_index: None,
        }
    }

    pub fn unavailable() -> Self {
        Self {
            state: AggregateState::Unavailable,
            value: None,
            available: false,
            first_index: None,
        }
    }

    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("state".into(), Value::String(self.state.as_str().into()));
        map.insert("value".into(), self.value.clone().unwrap_or(Value::Null));
        map.insert("available".into(), Value::Bool(self.available));
        if let Some(idx) = self.first_index {
            map.insert("first_index".into(), json!(idx));
        }
        Value::Object(map)
    }
}

pub fn schema_json() -> Value {
    json!({
        "mixed": MIXED,
        "unavailable": UNAVAILABLE,
        "fields": FIELD_NAMES,
        "display_color_sources": DISPLAY_COLOR_SOURCES,
        "print_color_sources": PRINT_COLOR_SOURCES,
        "print_width_sources": PRINT_WIDTH_SOURCES,
        "linetype_sources": LINETYPE_SOURCES,
        "rhino3dm_unrepresentable": RHINO3DM_UNREPRESENTABLE,
        "unrepresentable_reason": UNREPRESENTABLE_REASON,
    })
}

pub fn is_known_field(field_name: &str) -> bool {
    FIELD_NAMES.contains(&field_name)
}

pub fn is_unrepresentable(field_name: &str) -> bool {
    RHINO3DM_UNREPRESENTABLE.contains(&field_name)
}

pub fn capability_for_field(field_name: &str) -> Result<Capability, String> {
    if !is_known_field(field_name) {
        return Err(field_name.to_string());
    }
    if is_unrepresentable(field_name) {
        return Ok(Capability::unsupported(UNREPRESENTABLE_REASON));
    }
    Ok(Capability::supported())
}

pub fn all_capabilities_json() -> Map<String, Value> {
    let mut out = Map::new();
    for name in FIELD_NAMES {
        let cap = if is_unrepresentable(name) {
            Capability::unsupported(UNREPRESENTABLE_REASON)
        } else {
            Capability::supported()
        };
        out.insert(name.into(), cap.to_json());
    }
    out
}

fn format_repr(value: &Value) -> String {
    match value {
        Value::String(s) => format!("'{s}'"),
        other => other.to_string(),
    }
}

fn validate_source_field(
    obj: &Map<String, Value>,
    field_name: &str,
    allowed: &[&str],
) -> Result<(), String> {
    let Some(value) = obj.get(field_name) else {
        return Ok(());
    };
    if value.is_null() {
        return Ok(());
    }
    let normalized = match value {
        Value::String(s) => s.to_ascii_lowercase(),
        _ => {
            return Err(format!("invalid {field_name}: {}", format_repr(value)));
        }
    };
    if !allowed.contains(&normalized.as_str()) {
        return Err(format!("invalid {field_name}: {}", format_repr(value)));
    }
    Ok(())
}

fn validate_non_negative_number(obj: &Map<String, Value>, field_name: &str) -> Result<(), String> {
    let Some(value) = obj.get(field_name) else {
        return Ok(());
    };
    if value.is_null() {
        return Ok(());
    }
    let Some(num) = value.as_f64() else {
        return Err(format!("{field_name} cannot be negative"));
    };
    if !num.is_finite() || num < 0.0 {
        return Err(format!("{field_name} cannot be negative"));
    }
    Ok(())
}

/// Validate all source enumerations and numeric invariants for one `ObjectProperties`.
pub fn validate_object_properties(obj: &Map<String, Value>) -> Result<(), String> {
    validate_source_field(obj, "display_color_source", &DISPLAY_COLOR_SOURCES)?;
    validate_source_field(obj, "print_color_source", &PRINT_COLOR_SOURCES)?;
    validate_source_field(obj, "print_width_source", &PRINT_WIDTH_SOURCES)?;
    validate_source_field(obj, "linetype_source", &LINETYPE_SOURCES)?;

    if let Some(density) = obj.get("isocurve_density") {
        if !density.is_null() {
            let valid = density.as_i64().is_some_and(|v| (0..=3).contains(&v));
            if !valid {
                return Err("isocurve_density must be one of the supported values 0..3".into());
            }
        }
    }

    validate_non_negative_number(obj, "linetype_scale")?;
    validate_non_negative_number(obj, "print_width")?;

    Ok(())
}

fn is_nan_sentinel(val: &Value) -> bool {
    val.as_object()
        .filter(|m| m.len() == 1)
        .and_then(|m| m.get("__nonfinite__"))
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("nan") || s.eq_ignore_ascii_case("-nan"))
}

fn int_equals_float(i: i128, f: f64) -> bool {
    if !f.is_finite() || f.fract() != 0.0 {
        return false;
    }
    if f < (i128::MIN as f64) || f >= (-(i128::MIN as f64)) {
        return false;
    }
    (f as i128) == i
}

fn numbers_equal(a: &serde_json::Number, b: &serde_json::Number) -> bool {
    if let (Some(ia), Some(ib)) = (a.as_i64(), b.as_i64()) {
        return ia == ib;
    }
    if let (Some(ua), Some(ub)) = (a.as_u64(), b.as_u64()) {
        return ua == ub;
    }
    if let (Some(ia), Some(fb)) = (a.as_i64(), b.as_f64()) {
        return int_equals_float(i128::from(ia), fb);
    }
    if let (Some(ua), Some(fb)) = (a.as_u64(), b.as_f64()) {
        return int_equals_float(i128::from(ua), fb);
    }
    if let (Some(fa), Some(ib)) = (a.as_f64(), b.as_i64()) {
        return int_equals_float(i128::from(ib), fa);
    }
    if let (Some(fa), Some(ub)) = (a.as_f64(), b.as_u64()) {
        return int_equals_float(i128::from(ub), fa);
    }
    match (a.as_f64(), b.as_f64()) {
        (Some(fa), Some(fb)) => fa == fb,
        _ => a == b,
    }
}

/// Value equality for CAD property aggregation:
/// - `NaN` sentinels (`{"__nonfinite__": "nan" | "-nan"}`) never equal anything,
///   including themselves (IEEE 754 semantics).
/// - objects compare by key-value content regardless of key order.
/// - numbers compare with exact 64-bit integer precision (no `f64` rounding above
///   2^53) and exact integer-to-float equality (`1 == 1.0`, `2^53 + 1 != 2^53`).
/// - booleans are intentionally distinct from numbers (CAD-strict divergence from
///   Python's `bool`-subclasses-`int` rule, so `[True, 1]` aggregates to `MIXED`).
pub fn values_equal(left: &Value, right: &Value) -> bool {
    if is_nan_sentinel(left) || is_nan_sentinel(right) {
        return false;
    }
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => numbers_equal(a, b),
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| values_equal(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|bv| values_equal(v, bv)))
        }
        _ => false,
    }
}

/// Collapse a sequence of property values using CAD-style same/mixed/unavailable semantics.
///
/// `Value::Null` means unavailable. An empty sequence or all-null sequence gives
/// `UNAVAILABLE`. A mix of present and null values gives `MIXED`, never collapsing
/// to the first object's value.
pub fn aggregate_values(values: &[Value]) -> AggregateValue {
    let mut first: Option<(usize, &Value)> = None;
    let mut present_count: usize = 0;

    for (idx, val) in values.iter().enumerate() {
        if !val.is_null() {
            present_count += 1;
            if first.is_none() {
                first = Some((idx, val));
            }
        }
    }

    let Some((first_idx, first_val)) = first else {
        return AggregateValue::unavailable();
    };

    if present_count == values.len()
        && values
            .iter()
            .skip(first_idx + 1)
            .all(|v| values_equal(first_val, v))
    {
        return AggregateValue::same(first_val.clone(), first_idx);
    }

    AggregateValue::mixed()
}

/// Return one aggregate row per property for a selection of `ObjectProperties` objects.
///
/// - Empty selection: every field is `UNAVAILABLE` (`available: false`, `value: null`).
/// - Unrepresentable fields (`RHINO3DM_UNREPRESENTABLE`): always `UNAVAILABLE`, NEVER `MIXED`,
///   even if selected objects carry different values for that field.
/// - Representable fields: `aggregate_values` across the selection.
pub fn aggregate_selection(selection: &[Map<String, Value>]) -> Result<Map<String, Value>, String> {
    for obj in selection {
        validate_object_properties(obj)?;
    }

    let mut result = Map::new();
    if selection.is_empty() {
        for name in FIELD_NAMES {
            result.insert(name.into(), AggregateValue::unavailable().to_json());
        }
        return Ok(result);
    }

    let mut column = Vec::with_capacity(selection.len());
    for name in FIELD_NAMES {
        if is_unrepresentable(name) {
            result.insert(name.into(), AggregateValue::unavailable().to_json());
            continue;
        }
        column.clear();
        for obj in selection {
            column.push(obj.get(name).cloned().unwrap_or(Value::Null));
        }
        let agg = aggregate_values(&column);
        result.insert(name.into(), agg.to_json());
    }
    Ok(result)
}

/// Aggregate capability flags across a selection without claiming unsupported fields work.
///
/// Empty selection returns `Capability(false, false, "no selected object")` for every field.
pub fn aggregate_capabilities(selection_len: usize) -> Map<String, Value> {
    let mut result = Map::new();
    for name in FIELD_NAMES {
        let cap = if selection_len == 0 {
            Capability::unsupported(NO_SELECTED_OBJECT_REASON)
        } else if is_unrepresentable(name) {
            Capability::unsupported(UNREPRESENTABLE_REASON)
        } else {
            Capability::supported()
        };
        result.insert(name.into(), cap.to_json());
    }
    result
}
