//! Pure, immutable model for the reference CAD application Document Properties > Grid.
//!
//! MEASURED from `documentproperties/grid` (reference CAD application 8 help): the grid covers a
//! specified portion of an infinite construction plane; Grid line count is the
//! number of minor lines from the CPlane origin to an edge and has a maximum of
//! 100,000; minor spacing, major interval, snap spacing, Show grid lines, Show
//! grid axes, Show world axis icon, and Apply to (active/all viewports) are the
//! available properties.
//!
//! OURS: the representation uses lower-snake-case keys and the scope values
//! `"active"` and `"all"`. This module plans settings application and manages
//! the per-viewport store only; it does not draw a grid or mutate a document.

use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub const ACTIVE: &str = "active";
pub const ALL: &str = "all";
pub const MAX_GRID_LINE_COUNT: u64 = 100_000;

// OURS initial values: the help specifies fields and bounds, not this profile's defaults.
pub const DEFAULT_SNAP_SPACING: f64 = 1.0;
pub const DEFAULT_MINOR_SPACING: f64 = 1.0;
pub const DEFAULT_MAJOR_INTERVAL: u64 = 10;
pub const DEFAULT_GRID_LINE_COUNT: u64 = 200;
pub const DEFAULT_SHOW_GRID: bool = true;
pub const DEFAULT_SHOW_GRID_AXES: bool = true;
pub const DEFAULT_SHOW_WORLD_AXES: bool = true;

const EXPECTED_FIELDS: [&str; 8] = [
    "apply_to",
    "grid_line_count",
    "major_interval",
    "minor_spacing",
    "show_grid",
    "show_grid_axes",
    "show_world_axes",
    "snap_spacing",
];

/// Domain validation or store error returned to callers without panicking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridSettingsError {
    message: String,
}

impl GridSettingsError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for GridSettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GridSettingsError {}

/// Viewport application scope for Document Properties > Grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApplyTo {
    Active,
    All,
}

impl ApplyTo {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => ACTIVE,
            Self::All => ALL,
        }
    }

    pub fn parse(value: &str) -> Result<Self, GridSettingsError> {
        match value {
            ACTIVE => Ok(Self::Active),
            ALL => Ok(Self::All),
            _ => Err(GridSettingsError::new(
                "apply_to must be exactly 'active' or 'all'",
            )),
        }
    }
}

/// Validated settings for one construction-plane grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridSettings {
    pub snap_spacing: f64,
    pub minor_spacing: f64,
    pub major_interval: u64,
    pub grid_line_count: u64,
    pub show_grid: bool,
    pub show_grid_axes: bool,
    pub show_world_axes: bool,
    pub apply_to: ApplyTo,
}

impl Default for GridSettings {
    fn default() -> Self {
        Self {
            snap_spacing: DEFAULT_SNAP_SPACING,
            minor_spacing: DEFAULT_MINOR_SPACING,
            major_interval: DEFAULT_MAJOR_INTERVAL,
            grid_line_count: DEFAULT_GRID_LINE_COUNT,
            show_grid: DEFAULT_SHOW_GRID,
            show_grid_axes: DEFAULT_SHOW_GRID_AXES,
            show_world_axes: DEFAULT_SHOW_WORLD_AXES,
            apply_to: ApplyTo::Active,
        }
    }
}

fn validate_positive_finite(name: &str, value: f64) -> Result<f64, GridSettingsError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(GridSettingsError::new(format!(
            "{name} must be a positive finite number"
        )));
    }
    Ok(value)
}

fn parse_positive_finite_json(name: &str, value: &Value) -> Result<f64, GridSettingsError> {
    let Some(num) = value.as_f64() else {
        return Err(GridSettingsError::new(format!(
            "{name} must be a positive finite number"
        )));
    };
    validate_positive_finite(name, num)
}

fn parse_positive_int_json(name: &str, value: &Value) -> Result<u64, GridSettingsError> {
    let Value::Number(num) = value else {
        return Err(GridSettingsError::new(format!(
            "{name} must be a positive integer"
        )));
    };
    if let Some(u) = num.as_u64() {
        if u == 0 {
            return Err(GridSettingsError::new(format!(
                "{name} must be a positive integer"
            )));
        }
        return Ok(u);
    }
    if let Some(i) = num.as_i64() {
        if i <= 0 {
            return Err(GridSettingsError::new(format!(
                "{name} must be a positive integer"
            )));
        }
        return Ok(i as u64);
    }
    // Floating-point JSON numbers (e.g. 10.0 or 10.5) are rejected to match Python's
    // strict `isinstance(value, int)` check.
    Err(GridSettingsError::new(format!(
        "{name} must be a positive integer"
    )))
}

fn parse_strict_bool_json(name: &str, value: &Value) -> Result<bool, GridSettingsError> {
    value
        .as_bool()
        .ok_or_else(|| GridSettingsError::new(format!("{name} must be exactly True or False")))
}

fn parse_apply_to_json(value: &Value) -> Result<ApplyTo, GridSettingsError> {
    let Some(s) = value.as_str() else {
        return Err(GridSettingsError::new(
            "apply_to must be exactly 'active' or 'all'",
        ));
    };
    ApplyTo::parse(s)
}

impl GridSettings {
    /// Construct and validate a `GridSettings` value.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        snap_spacing: f64,
        minor_spacing: f64,
        major_interval: u64,
        grid_line_count: u64,
        show_grid: bool,
        show_grid_axes: bool,
        show_world_axes: bool,
        apply_to: ApplyTo,
    ) -> Result<Self, GridSettingsError> {
        let snap_spacing = validate_positive_finite("snap_spacing", snap_spacing)?;
        let minor_spacing = validate_positive_finite("minor_spacing", minor_spacing)?;
        if major_interval == 0 {
            return Err(GridSettingsError::new(
                "major_interval must be a positive integer",
            ));
        }
        if grid_line_count == 0 {
            return Err(GridSettingsError::new(
                "grid_line_count must be a positive integer",
            ));
        }
        if grid_line_count > MAX_GRID_LINE_COUNT {
            return Err(GridSettingsError::new(format!(
                "grid_line_count must be between 1 and {MAX_GRID_LINE_COUNT}"
            )));
        }
        Ok(Self {
            snap_spacing,
            minor_spacing,
            major_interval,
            grid_line_count,
            show_grid,
            show_grid_axes,
            show_world_axes,
            apply_to,
        })
    }

    /// Return a deterministic plain-data JSON representation.
    pub fn to_dict(&self) -> Value {
        json!({
            "snap_spacing": self.snap_spacing,
            "minor_spacing": self.minor_spacing,
            "major_interval": self.major_interval,
            "grid_line_count": self.grid_line_count,
            "show_grid": self.show_grid,
            "show_grid_axes": self.show_grid_axes,
            "show_world_axes": self.show_world_axes,
            "apply_to": self.apply_to.as_str(),
        })
    }

    /// Build validated settings from a complete `to_dict` JSON object.
    pub fn from_dict_value(value: &Value) -> Result<Self, GridSettingsError> {
        let Some(map) = value.as_object() else {
            return Err(GridSettingsError::new(
                "grid settings must be restored from a mapping",
            ));
        };
        Self::from_dict_map(map)
    }

    /// Build validated settings from a complete `to_dict` JSON map.
    pub fn from_dict_map(map: &Map<String, Value>) -> Result<Self, GridSettingsError> {
        let expected: BTreeSet<&str> = EXPECTED_FIELDS.into_iter().collect();
        let actual: BTreeSet<&str> = map.keys().map(String::as_str).collect();
        if actual != expected {
            let missing: Vec<&str> = expected.difference(&actual).copied().collect();
            let extra: Vec<&str> = actual.difference(&expected).copied().collect();
            let mut details = Vec::new();
            if !missing.is_empty() {
                details.push(format!("missing {}", missing.join(", ")));
            }
            if !extra.is_empty() {
                details.push(format!("unknown {}", extra.join(", ")));
            }
            return Err(GridSettingsError::new(format!(
                "invalid grid settings mapping: {}",
                details.join("; ")
            )));
        }

        let snap_spacing = parse_positive_finite_json("snap_spacing", &map["snap_spacing"])?;
        let minor_spacing = parse_positive_finite_json("minor_spacing", &map["minor_spacing"])?;
        let major_interval = parse_positive_int_json("major_interval", &map["major_interval"])?;
        let grid_line_count = parse_positive_int_json("grid_line_count", &map["grid_line_count"])?;
        if grid_line_count > MAX_GRID_LINE_COUNT {
            return Err(GridSettingsError::new(format!(
                "grid_line_count must be between 1 and {MAX_GRID_LINE_COUNT}"
            )));
        }
        let show_grid = parse_strict_bool_json("show_grid", &map["show_grid"])?;
        let show_grid_axes = parse_strict_bool_json("show_grid_axes", &map["show_grid_axes"])?;
        let show_world_axes = parse_strict_bool_json("show_world_axes", &map["show_world_axes"])?;
        let apply_to = parse_apply_to_json(&map["apply_to"])?;

        Self::new(
            snap_spacing,
            minor_spacing,
            major_interval,
            grid_line_count,
            show_grid,
            show_grid_axes,
            show_world_axes,
            apply_to,
        )
    }

    /// Return a deterministic `(viewport_id, settings)` application plan.
    ///
    /// Input order is preserved, duplicate IDs are rejected, and active scope
    /// requires `active_viewport_id` to be present in `viewport_ids`.
    pub fn application_plan(
        &self,
        viewport_ids: &[String],
        active_viewport_id: Option<&str>,
    ) -> Result<Vec<(String, GridSettings)>, GridSettingsError> {
        let mut seen = BTreeSet::new();
        for id in viewport_ids {
            if !seen.insert(id.as_str()) {
                return Err(GridSettingsError::new(
                    "viewport_ids must contain unique IDs",
                ));
            }
        }
        match self.apply_to {
            ApplyTo::All => Ok(viewport_ids.iter().map(|id| (id.clone(), *self)).collect()),
            ApplyTo::Active => {
                let Some(active) = active_viewport_id else {
                    return Err(GridSettingsError::new(
                        "active viewport ID is required for active scope",
                    ));
                };
                if !seen.contains(active) {
                    return Err(GridSettingsError::new(
                        "active viewport ID is not in viewport_ids",
                    ));
                }
                Ok(vec![(active.to_owned(), *self)])
            }
        }
    }
}

/// Pure document/viewport store used by the `Grid` and `SnapSize` commands.
///
/// The store is deliberately separate from drawing. A document owns one
/// settings value per viewport; applying `active` or `all` changes those
/// values only. `apply` records one in-memory snapshot for model-level undo;
/// viewport redraw and UI application remain separate responsibilities.
#[derive(Debug, Clone, PartialEq)]
pub struct GridSettingsStore {
    order: Vec<String>,
    settings: BTreeMap<String, GridSettings>,
    active_viewport_id: String,
    undo_stack: Vec<Vec<(String, GridSettings)>>,
}

impl GridSettingsStore {
    /// Create a store from an ordered list of `(viewport_id, GridSettings)` pairs.
    pub fn new(
        entries: Vec<(String, GridSettings)>,
        active_viewport_id: Option<String>,
    ) -> Result<Self, GridSettingsError> {
        if entries.is_empty() {
            return Err(GridSettingsError::new("at least one viewport is required"));
        }
        let mut order = Vec::with_capacity(entries.len());
        let mut settings = BTreeMap::new();
        for (id, value) in entries {
            if settings.insert(id.clone(), value).is_some() {
                return Err(GridSettingsError::new("viewport IDs must be unique"));
            }
            order.push(id);
        }
        let active = match active_viewport_id {
            Some(id) => {
                if !settings.contains_key(&id) {
                    return Err(GridSettingsError::new(
                        "active viewport ID is not in viewport settings",
                    ));
                }
                id
            }
            None => order[0].clone(),
        };
        Ok(Self {
            order,
            settings,
            active_viewport_id: active,
            undo_stack: Vec::new(),
        })
    }

    pub fn viewport_ids(&self) -> &[String] {
        &self.order
    }

    pub fn active_viewport_id(&self) -> &str {
        &self.active_viewport_id
    }

    pub fn set_active_viewport_id(&mut self, id: String) {
        self.active_viewport_id = id;
    }

    /// Keep live pane keys in the store without resetting existing settings.
    ///
    /// Existing keys retain their settings; newly visible panes receive the
    /// default profile; removed panes are pruned.
    pub fn sync_viewports(
        &mut self,
        viewport_ids: &[String],
        active_viewport_id: Option<&str>,
    ) -> Result<(), GridSettingsError> {
        if viewport_ids.is_empty() {
            return Err(GridSettingsError::new("at least one viewport is required"));
        }
        let mut seen = BTreeSet::new();
        for id in viewport_ids {
            if !seen.insert(id.as_str()) {
                return Err(GridSettingsError::new(
                    "viewport_ids must contain unique IDs",
                ));
            }
        }
        let desired_active = active_viewport_id.unwrap_or(self.active_viewport_id.as_str());
        let next_active = if seen.contains(desired_active) {
            desired_active.to_owned()
        } else {
            viewport_ids[0].clone()
        };

        let default = GridSettings::default();
        let mut next_settings = BTreeMap::new();
        for id in viewport_ids {
            let value = self.settings.get(id).copied().unwrap_or(default);
            next_settings.insert(id.clone(), value);
        }
        self.order = viewport_ids.to_vec();
        self.settings = next_settings;
        self.active_viewport_id = next_active;
        Ok(())
    }

    pub fn settings_for(&self, viewport_id: &str) -> Result<GridSettings, GridSettingsError> {
        self.settings
            .get(viewport_id)
            .copied()
            .ok_or_else(|| GridSettingsError::new(format!("unknown viewport ID: '{viewport_id}'")))
    }

    pub fn snapshot(&self) -> Vec<(String, GridSettings)> {
        self.order
            .iter()
            .filter_map(|id| self.settings.get(id).map(|s| (id.clone(), *s)))
            .collect()
    }

    /// Apply validated settings and return the changed viewport IDs in order.
    pub fn apply(&mut self, settings: GridSettings) -> Result<Vec<String>, GridSettingsError> {
        let plan =
            settings.application_plan(&self.order, Some(self.active_viewport_id.as_str()))?;
        let mut changed = Vec::new();
        for (viewport_id, value) in &plan {
            let Some(current) = self.settings.get(viewport_id) else {
                return Err(GridSettingsError::new(format!(
                    "unknown viewport ID: '{viewport_id}'"
                )));
            };
            if *current != *value {
                changed.push(viewport_id.clone());
            }
        }
        if !changed.is_empty() {
            self.undo_stack.push(self.snapshot());
            for (viewport_id, value) in plan {
                self.settings.insert(viewport_id, value);
            }
        }
        Ok(changed)
    }

    /// Change only snap spacing in the requested viewport scope.
    pub fn apply_snap_spacing(
        &mut self,
        spacing: f64,
        apply_to: ApplyTo,
    ) -> Result<Vec<String>, GridSettingsError> {
        let probe = GridSettings::new(
            spacing,
            DEFAULT_MINOR_SPACING,
            DEFAULT_MAJOR_INTERVAL,
            DEFAULT_GRID_LINE_COUNT,
            DEFAULT_SHOW_GRID,
            DEFAULT_SHOW_GRID_AXES,
            DEFAULT_SHOW_WORLD_AXES,
            apply_to,
        )?;
        let targets: Vec<String> = match apply_to {
            ApplyTo::All => self.order.clone(),
            ApplyTo::Active => {
                if !self.settings.contains_key(&self.active_viewport_id) {
                    return Err(GridSettingsError::new(
                        "active viewport ID is not in viewport_ids",
                    ));
                }
                vec![self.active_viewport_id.clone()]
            }
        };
        let mut changed = Vec::new();
        for viewport_id in &targets {
            if let Some(current) = self.settings.get(viewport_id) {
                if current.snap_spacing != probe.snap_spacing {
                    changed.push(viewport_id.clone());
                }
            }
        }
        if !changed.is_empty() {
            self.undo_stack.push(self.snapshot());
            for viewport_id in &changed {
                if let Some(current) = self.settings.get_mut(viewport_id) {
                    current.snap_spacing = probe.snap_spacing;
                    current.apply_to = apply_to;
                }
            }
        }
        Ok(changed)
    }

    /// Restore the latest store snapshot, if one exists.
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.order = prev.iter().map(|(id, _)| id.clone()).collect();
        self.settings = prev.into_iter().collect();
        true
    }

    pub fn undo_count(&self) -> usize {
        self.undo_stack.len()
    }
}
