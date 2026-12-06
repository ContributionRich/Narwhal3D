//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Project` command `OutputLayer` policy and layer-index resolution.
//!
//! Public reference documentation (`Project` command):
//!   * `OutputLayer` specifies the layer for the results of the command.
//!   * `Current`: places the results on the current layer.
//!   * `Input`: places the results on the same layer as the input.
//!   * `TargetObject`: places the results on the same layer as the target surface.
//!
//! Within existing CPlane projection scope (`ProjectCmd` onto the active
//! construction plane along `CPlaneZ`, with no target surface/object), `Current`
//! and `Input` are supported while `TargetObject` is excluded and must be
//! explicitly refused.
//!
//! `OURS:` returning `None` for `Current` leaves active-layer resolution to the
//! document publication boundary (`NarwhalModel.add_object`), preserving
//! current-layer changes without duplicating document state in Rust.

/// Supported `OutputLayer` modes in CPlane projection scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectOutputLayerPolicy {
    /// Place projected geometry on the document's active/current layer.
    Current,
    /// Place projected geometry on the input object's layer.
    Input,
}

/// Explicit refusal reasons for `Project` `OutputLayer` resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectOutputLayerError {
    /// `TargetObject` requires a target surface/object, excluded in CPlane scope.
    TargetObjectUnsupported,
    /// Unrecognized `OutputLayer` option value or invalid negative layer index.
    InvalidMode,
}

/// Parse and validate an `OutputLayer` mode string for CPlane projection.
pub fn parse_project_output_layer(
    mode: &str,
) -> Result<ProjectOutputLayerPolicy, ProjectOutputLayerError> {
    match mode {
        "Current" => Ok(ProjectOutputLayerPolicy::Current),
        "Input" => Ok(ProjectOutputLayerPolicy::Input),
        "TargetObject" => Err(ProjectOutputLayerError::TargetObjectUnsupported),
        _ => Err(ProjectOutputLayerError::InvalidMode),
    }
}

/// Resolve the target layer index for `Project` in CPlane scope.
///
/// * Returns `Ok(None)` when the output should land on the current layer
///   (`Current`, or `Input` during option-set validation with `input_layer = None`).
/// * Returns `Ok(Some(idx))` when `Input` is active and a non-negative
///   `input_layer` is supplied.
/// * Refuses `TargetObject` and invalid inputs explicitly.
pub fn resolve_project_output_layer(
    mode: &str,
    input_layer: Option<i32>,
) -> Result<Option<i32>, ProjectOutputLayerError> {
    match parse_project_output_layer(mode)? {
        ProjectOutputLayerPolicy::Current => Ok(None),
        ProjectOutputLayerPolicy::Input => match input_layer {
            None => Ok(None),
            Some(idx) if idx >= 0 => Ok(Some(idx)),
            Some(_) => Err(ProjectOutputLayerError::InvalidMode),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_uses_current_layer_even_when_input_is_on_another_layer() {
        assert_eq!(resolve_project_output_layer("Current", None), Ok(None));
        assert_eq!(resolve_project_output_layer("Current", Some(0)), Ok(None));
        assert_eq!(resolve_project_output_layer("Current", Some(2)), Ok(None));
    }

    #[test]
    fn input_preserves_distinct_source_layer_index() {
        assert_eq!(resolve_project_output_layer("Input", None), Ok(None));
        assert_eq!(resolve_project_output_layer("Input", Some(0)), Ok(Some(0)));
        assert_eq!(resolve_project_output_layer("Input", Some(2)), Ok(Some(2)));
        assert_eq!(
            resolve_project_output_layer("Input", Some(17)),
            Ok(Some(17))
        );
    }

    #[test]
    fn target_object_is_explicitly_refused_in_cplane_scope() {
        assert_eq!(
            resolve_project_output_layer("TargetObject", None),
            Err(ProjectOutputLayerError::TargetObjectUnsupported)
        );
        assert_eq!(
            resolve_project_output_layer("TargetObject", Some(2)),
            Err(ProjectOutputLayerError::TargetObjectUnsupported)
        );
    }

    #[test]
    fn unknown_modes_and_negative_input_layers_are_refused() {
        for bad in ["", "current", "input", "Target", "Bogus"] {
            assert_eq!(
                resolve_project_output_layer(bad, Some(1)),
                Err(ProjectOutputLayerError::InvalidMode),
                "unexpectedly accepted {bad:?}"
            );
        }
        assert_eq!(
            resolve_project_output_layer("Input", Some(-1)),
            Err(ProjectOutputLayerError::InvalidMode)
        );
        // `Current` does not read `input_layer`; it always selects the active layer.
        assert_eq!(resolve_project_output_layer("Current", Some(-1)), Ok(None));
    }
}
