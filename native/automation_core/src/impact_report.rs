//! Bounded pre-approval impact report for a staged modeling ticket.
//!
//! OURS: Pure policy and classification over an existing staged `modeling::Batch`,
//! `modeling::Context`, and host-supplied `InspectedObject` snapshots. Grants no
//! approval, triggers no publication or Undo, and never exposes the raw local
//! document fingerprint digest.

use crate::{
    catalog,
    modeling::{Action, Batch, Context, Mode, Step, Ticket},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const IMPACT_REPORT_SCHEMA_VERSION: u32 = 1;
pub const MAX_INSPECTED_OBJECTS: usize = 128;
pub const MAX_REPORT_BYTES: usize = 65_536;
const MAX_STRING_LEN: usize = 128;
const MAX_FACE_TYPE_KEYS: usize = 32;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ObjectAttributes {
    #[serde(default)]
    pub layer_id: Option<String>,
    #[serde(default)]
    pub color: Option<[u8; 4]>,
    #[serde(default)]
    pub color_source: Option<String>,
    #[serde(default)]
    pub visible: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GeometryEvidence {
    #[serde(default)]
    pub available: Option<bool>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub valid: Option<bool>,
    #[serde(rename = "type", default)]
    pub geometry_type: Option<String>,
    #[serde(default)]
    pub bounds: Option<[[f64; 3]; 2]>,
    #[serde(default)]
    pub solid: Option<bool>,
    #[serde(default)]
    pub airtight: Option<bool>,
    #[serde(default)]
    pub volume: Option<f64>,
    #[serde(default)]
    pub closed: Option<bool>,
    #[serde(default)]
    pub planar: Option<bool>,
    #[serde(default)]
    pub degree: Option<u64>,
    #[serde(default)]
    pub recipe_kind: Option<String>,
    #[serde(default)]
    pub face_types: Option<BTreeMap<String, u64>>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct InspectedObject {
    pub object_id: String,
    #[serde(default)]
    pub available: Option<bool>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub locked: Option<bool>,
    #[serde(default)]
    pub layer_locked: Option<bool>,
    #[serde(default)]
    pub attributes: Option<ObjectAttributes>,
    #[serde(default)]
    pub geometry: Option<GeometryEvidence>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TargetRole {
    ReadOnlyDependency,
    Replacement,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImpactKind {
    ReadOnly,
    NameOnly,
    AttributesOnly,
    GeometryReplacement,
    NewObject,
    LayerCreation,
    LayerUpdate,
    DocumentSettings,
    GroupCreation,
    GroupUpdate,
    Ungroup,
    UndoLastAiBatch,
    ReturnToHistoryStep,
    BlockInsertion,
    BlockCreation,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ObjectEvidence {
    pub object_id: String,
    pub available: bool,
    pub name: Option<String>,
    pub locked: Option<bool>,
    pub layer_locked: Option<bool>,
    pub attributes_available: bool,
    pub attributes: Option<ObjectAttributes>,
    pub measurements_available: bool,
    pub unavailable_measurements: Vec<String>,
    pub measurement_code: Option<String>,
    pub geometry: Option<GeometryEvidence>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct TargetImpact {
    pub object_id: String,
    pub role: TargetRole,
    pub impact_kind: ImpactKind,
    pub preserved_identity: bool,
    pub deleted_and_recreated: bool,
    pub geometry_changed: bool,
    pub exact_geometry_unchanged: bool,
    pub attributes_changed: bool,
    pub changed_attribute_fields: Vec<String>,
    pub referencing_steps: Vec<String>,
    pub replacing_step: Option<String>,
    pub evidence: ObjectEvidence,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ProposedOutput {
    pub step_id: String,
    pub step_name: String,
    pub op: String,
    pub replace_target: Option<String>,
    pub creates_new_object: bool,
    pub preserved_identity: bool,
    pub deleted_and_recreated: bool,
    pub impact_kind: ImpactKind,
    pub geometry_changed: bool,
    pub exact_geometry_unchanged: bool,
    pub attributes_changed: bool,
    pub changed_attribute_fields: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct StagedContextSummary {
    pub document_session: String,
    pub units: String,
    pub tolerance: f64,
    pub undo_top_serial: u64,
    pub context_bound: bool,
    pub fingerprint_matched: bool,
    pub raw_fingerprint_exposed: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ImpactReport {
    pub schema_version: u32,
    pub ticket: Ticket,
    pub batch_label: String,
    pub mode: Mode,
    pub ticket_state: String,
    pub approval_granted: bool,
    pub requires_owner_decision: bool,
    pub publication_callbacks: u64,
    pub document_undo_steps: u64,
    pub context: StagedContextSummary,
    pub dependencies_read: Vec<String>,
    pub read_only_dependencies: Vec<String>,
    pub replacements: Vec<String>,
    pub new_outputs: Vec<String>,
    pub protected_unaffected: Vec<String>,
    pub geometry_impact_present: bool,
    pub targets: Vec<TargetImpact>,
    pub proposed_outputs: Vec<ProposedOutput>,
    pub unavailable_measurement_targets: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document_settings: Option<crate::document_settings::DocumentSettingsSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchClassification {
    pub dependencies_read: Vec<String>,
    pub read_only_dependencies: Vec<String>,
    pub replacements: Vec<String>,
    pub new_outputs: Vec<String>,
}

fn valid_optional_str(value: &Option<String>) -> bool {
    value
        .as_deref()
        .is_none_or(|s| s.len() <= MAX_STRING_LEN && !s.chars().any(char::is_control))
}

fn validate_inspected_objects(objects: &[InspectedObject]) -> Result<(), &'static str> {
    if objects.len() > MAX_INSPECTED_OBJECTS {
        return Err("impact_inspection_budget");
    }
    let mut seen = BTreeSet::new();
    for obj in objects {
        if !catalog::uuid(&obj.object_id) {
            return Err("invalid_impact_object_id");
        }
        if !seen.insert(obj.object_id.to_ascii_lowercase()) {
            return Err("duplicate_impact_object");
        }
        if !valid_optional_str(&obj.code) || !valid_optional_str(&obj.name) {
            return Err("invalid_impact_inspection");
        }
        if let Some(attrs) = &obj.attributes {
            if let Some(layer_id) = &attrs.layer_id
                && !catalog::uuid(layer_id)
            {
                return Err("invalid_impact_inspection");
            }
            if !valid_optional_str(&attrs.color_source) {
                return Err("invalid_impact_inspection");
            }
        }
        if let Some(geom) = &obj.geometry {
            if !valid_optional_str(&geom.code)
                || !valid_optional_str(&geom.geometry_type)
                || !valid_optional_str(&geom.recipe_kind)
            {
                return Err("invalid_impact_inspection");
            }
            if let Some(bounds) = &geom.bounds {
                for (&lo, &hi) in bounds[0].iter().zip(bounds[1].iter()) {
                    if !lo.is_finite()
                        || !hi.is_finite()
                        || lo.abs() > 1e9
                        || hi.abs() > 1e9
                        || lo > hi
                    {
                        return Err("invalid_impact_inspection");
                    }
                }
            }
            if let Some(vol) = geom.volume
                && (!vol.is_finite() || !(0.0..=1e18).contains(&vol))
            {
                return Err("invalid_impact_inspection");
            }
            if let Some(face_types) = &geom.face_types
                && (face_types.len() > MAX_FACE_TYPE_KEYS
                    || face_types
                        .keys()
                        .any(|k| k.is_empty() || k.len() > 64 || k.chars().any(char::is_control)))
            {
                return Err("invalid_impact_inspection");
            }
        }
    }
    Ok(())
}

fn action_op_name(action: &Action) -> &'static str {
    match action {
        Action::Undo { .. } => "undo",
        Action::UndoTo { .. } => "undo_to",
        Action::Point { .. } => "point",
        Action::Circle { .. } => "circle",
        Action::Curve { .. } => "curve",
        Action::Nurbs { .. } => "nurbs",
        Action::NurbsSurface { .. } => "nurbs_surface",
        Action::Box { .. } => "box",
        Action::Sphere { .. } => "sphere",
        Action::Cylinder { .. } => "cylinder",
        Action::Cone { .. } => "cone",
        Action::Transform { .. } => "transform",
        Action::Mirror { .. } => "mirror",
        Action::Array { .. } => "array",
        Action::Revolve { .. } => "revolve",
        Action::Pipe { .. } => "pipe",
        Action::Extrude { .. } => "extrude",
        Action::Boolean { .. } => "boolean",
        Action::Loft { .. } => "loft",
        Action::Join { .. } => "join",
        Action::Cap { .. } => "cap",
        Action::Bevel { .. } => "bevel",
        Action::Thickness { .. } => "thickness",
        Action::Outline { .. } => "outline",
        Action::OffsetCurve { .. } => "offset_curve",
        Action::SplitCurve { .. } => "split_curve",
        Action::TrimCurve { .. } => "trim_curve",
        Action::Attributes { .. } => "attributes",
        Action::CreateLayer { .. } => "create_layer",
        Action::UpdateLayer { .. } => "update_layer",
        Action::CreateGroup { .. } => "create_group",
        Action::Command { .. } => "command",
        Action::UpdateGroup { .. } => "update_group",
        Action::Ungroup { .. } => "ungroup",
        Action::InsertBlock { .. } => "insert_block",
        Action::CreateBlock { .. } => "create_block",
        Action::DocumentSettings { .. } => "document_settings",
    }
}

fn classify_step_impact(step: &Step, context: &Context) -> (ImpactKind, bool, bool, Vec<String>) {
    match &step.action {
        Action::Attributes {
            name,
            layer_id,
            color,
            visible,
            user_text,
            ..
        } => {
            let mut fields = Vec::new();
            if name.is_some() {
                fields.push("name".to_string());
            }
            if layer_id.is_some() {
                fields.push("layer_id".to_string());
            }
            if color.is_some() {
                fields.push("color".to_string());
            }
            if visible.is_some() {
                fields.push("visible".to_string());
            }
            if user_text.is_some() {
                fields.push("user_text".to_string());
            }
            let kind = if fields.len() == 1 && fields.first().is_some_and(|f| f == "name") {
                ImpactKind::NameOnly
            } else {
                ImpactKind::AttributesOnly
            };
            (kind, false, true, fields)
        }
        Action::CreateLayer { .. } => (ImpactKind::LayerCreation, false, false, Vec::new()),
        Action::DocumentSettings {
            unit_system,
            scale_geometry,
            absolute_tolerance,
            angle_tolerance_degrees,
            relative_tolerance,
        } => {
            let mut fields = Vec::new();
            if unit_system.is_some() {
                fields.push("unit_system".to_string());
            }
            if scale_geometry.is_some() {
                fields.push("scale_geometry".to_string());
            }
            if absolute_tolerance.is_some() {
                fields.push("absolute_tolerance".to_string());
            }
            if angle_tolerance_degrees.is_some() {
                fields.push("angle_tolerance_degrees".to_string());
            }
            if relative_tolerance.is_some() {
                fields.push("relative_tolerance".to_string());
            }
            let will_scale = unit_system
                .as_deref()
                .and_then(|u| crate::document_settings::canonical_unit_system(u).ok())
                .is_some_and(|target| target != context.units)
                && *scale_geometry == Some(true);
            (ImpactKind::DocumentSettings, will_scale, false, fields)
        }
        Action::UpdateLayer {
            name,
            color,
            visible,
            locked,
            make_current,
            ..
        } => {
            let mut fields = Vec::new();
            if name.is_some() {
                fields.push("name".to_string());
            }
            if color.is_some() {
                fields.push("color".to_string());
            }
            if visible.is_some() {
                fields.push("visible".to_string());
            }
            if locked.is_some() {
                fields.push("locked".to_string());
            }
            if *make_current == Some(true) {
                fields.push("make_current".to_string());
            }
            (ImpactKind::LayerUpdate, false, true, fields)
        }
        Action::CreateGroup { .. } => (ImpactKind::GroupCreation, false, false, Vec::new()),
        Action::InsertBlock { .. } => (ImpactKind::BlockInsertion, false, false, Vec::new()),
        Action::CreateBlock { .. } => (ImpactKind::BlockCreation, false, true, Vec::new()),
        Action::UpdateGroup { .. } => (ImpactKind::GroupUpdate, false, false, Vec::new()),
        Action::Ungroup { .. } => (ImpactKind::Ungroup, false, false, Vec::new()),
        Action::Undo { .. } => (ImpactKind::UndoLastAiBatch, false, false, Vec::new()),
        Action::UndoTo { .. } => (ImpactKind::ReturnToHistoryStep, false, false, Vec::new()),
        _ => {
            if step.replace.is_some() {
                (ImpactKind::GeometryReplacement, true, false, Vec::new())
            } else {
                (ImpactKind::NewObject, true, false, Vec::new())
            }
        }
    }
}

/// Classify a validated modeling batch into read dependencies, explicit
/// replacements, read-only dependencies, and newly created output step IDs.
pub fn classify_batch(batch: &Batch) -> BatchClassification {
    let mut dependencies_read = BTreeSet::new();
    let mut replacements = BTreeSet::new();
    let mut new_outputs = Vec::new();

    for step in &batch.steps {
        for reference in step.action.references() {
            if catalog::uuid(reference) {
                dependencies_read.insert(reference.to_string());
            }
        }
        if let Some(target) = &step.replace {
            if catalog::uuid(target) {
                dependencies_read.insert(target.clone());
                replacements.insert(target.clone());
            }
        } else if step.publish
            && !matches!(
                step.action,
                Action::Undo { .. }
                    | Action::UndoTo { .. }
                    | Action::CreateLayer { .. }
                    | Action::UpdateLayer { .. }
                    | Action::CreateGroup { .. }
                    | Action::UpdateGroup { .. }
                    | Action::Ungroup { .. }
                    | Action::InsertBlock { .. }
                    | Action::CreateBlock { .. }
                    | Action::DocumentSettings { .. }
            )
        {
            new_outputs.push(step.id.clone());
        }
    }

    let read_only_dependencies: Vec<String> = dependencies_read
        .iter()
        .filter(|id| !replacements.contains(*id))
        .cloned()
        .collect();

    BatchClassification {
        dependencies_read: dependencies_read.into_iter().collect(),
        read_only_dependencies,
        replacements: replacements.into_iter().collect(),
        new_outputs,
    }
}

fn build_object_evidence(obj: &InspectedObject) -> ObjectEvidence {
    let attributes_available = obj.attributes.is_some();
    let mut unavailable_measurements = Vec::new();
    let measurement_code;

    match &obj.geometry {
        None => {
            unavailable_measurements.push("exact_geometry".to_string());
            unavailable_measurements.push("bounds".to_string());
            unavailable_measurements.push("volume".to_string());
            measurement_code = obj
                .code
                .clone()
                .or_else(|| Some("geometry_measurements_unavailable".to_string()));
        }
        Some(geom) => {
            if geom.available == Some(false) || geom.valid == Some(false) {
                unavailable_measurements.push("exact_geometry".to_string());
                unavailable_measurements.push("bounds".to_string());
                unavailable_measurements.push("volume".to_string());
                measurement_code = geom
                    .code
                    .clone()
                    .or_else(|| Some("exact_measurement_unavailable".to_string()));
            } else {
                if geom.bounds.is_none() {
                    unavailable_measurements.push("bounds".to_string());
                }
                if geom.solid == Some(true) {
                    if geom.volume.is_none() {
                        unavailable_measurements.push("volume".to_string());
                    }
                    if geom.airtight.is_none() {
                        unavailable_measurements.push("airtight".to_string());
                    }
                }
                if matches!(
                    geom.geometry_type.as_deref(),
                    Some("Brep") | Some("Extrusion")
                ) {
                    if geom.recipe_kind.is_none() {
                        unavailable_measurements.push("recipe_kind".to_string());
                    }
                    if geom.face_types.is_none() {
                        unavailable_measurements.push("face_types".to_string());
                    }
                }
                measurement_code = if unavailable_measurements.is_empty() {
                    None
                } else {
                    geom.code
                        .clone()
                        .or_else(|| Some("partial_measurements_unavailable".to_string()))
                };
            }
        }
    }

    let measurements_available = unavailable_measurements.is_empty();
    ObjectEvidence {
        object_id: obj.object_id.clone(),
        available: true,
        name: obj.name.clone(),
        locked: obj.locked,
        layer_locked: obj.layer_locked,
        attributes_available,
        attributes: obj.attributes.clone(),
        measurements_available,
        unavailable_measurements,
        measurement_code,
        geometry: obj.geometry.clone(),
    }
}

/// Build a bounded, context-bound impact report for an existing staged modeling ticket.
/// Never grants approval or alters gate state.
pub fn build_report(
    ticket: &Ticket,
    batch: &Batch,
    context: &Context,
    mode: Mode,
    requires_owner_decision: bool,
    inspected_objects: Vec<InspectedObject>,
) -> Result<ImpactReport, &'static str> {
    validate_inspected_objects(&inspected_objects)?;
    let classification = classify_batch(batch);

    let mut by_id: BTreeMap<String, &InspectedObject> = BTreeMap::new();
    for obj in &inspected_objects {
        by_id.insert(obj.object_id.to_ascii_lowercase(), obj);
    }

    // Refuse missing targets by name (both read dependencies and explicit replacements).
    for target_id in &classification.dependencies_read {
        let Some(obj) = by_id.get(&target_id.to_ascii_lowercase()) else {
            return Err("impact_target_missing");
        };
        if obj.available == Some(false) || obj.code.as_deref() == Some("object_not_found") {
            return Err("impact_target_missing");
        }
    }

    // Refuse locked replacement targets or replacement targets on locked layers by name.
    // Read-only dependencies may be locked without blocking the batch.
    let replacement_set: BTreeSet<String> = classification
        .replacements
        .iter()
        .map(|id| id.to_ascii_lowercase())
        .collect();
    for target_id in &classification.replacements {
        let Some(obj) = by_id.get(&target_id.to_ascii_lowercase()) else {
            return Err("impact_target_missing");
        };
        if obj.locked == Some(true) {
            return Err("impact_target_locked");
        }
        if obj.layer_locked == Some(true) {
            return Err("impact_target_layer_locked");
        }
    }

    // Map referencing steps and replacing step per target UUID.
    let mut referencing_steps: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut replacing_step: BTreeMap<String, &Step> = BTreeMap::new();
    let mut proposed_outputs = Vec::new();

    for step in &batch.steps {
        for reference in step.action.references() {
            if catalog::uuid(reference) {
                referencing_steps
                    .entry(reference.to_ascii_lowercase())
                    .or_default()
                    .push(step.id.clone());
            }
        }
        if let Some(target) = &step.replace
            && catalog::uuid(target)
        {
            replacing_step.insert(target.to_ascii_lowercase(), step);
        }
        if step.publish {
            let (impact_kind, geometry_changed, attributes_changed, changed_attribute_fields) =
                classify_step_impact(step, context);
            let creates_new_object = step.replace.is_none()
                && !matches!(
                    step.action,
                    Action::Undo { .. }
                        | Action::UndoTo { .. }
                        | Action::CreateLayer { .. }
                        | Action::UpdateLayer { .. }
                        | Action::CreateGroup { .. }
                        | Action::UpdateGroup { .. }
                        | Action::Ungroup { .. }
                        | Action::InsertBlock { .. }
                        | Action::CreateBlock { .. }
                        | Action::DocumentSettings { .. }
                );
            proposed_outputs.push(ProposedOutput {
                step_id: step.id.clone(),
                step_name: step.name.clone(),
                op: action_op_name(&step.action).to_string(),
                replace_target: step.replace.clone(),
                creates_new_object,
                preserved_identity: step.replace.is_some(),
                deleted_and_recreated: false,
                impact_kind,
                geometry_changed,
                exact_geometry_unchanged: !geometry_changed,
                attributes_changed,
                changed_attribute_fields,
            });
        }
    }

    let mut targets = Vec::with_capacity(classification.dependencies_read.len());
    let mut unavailable_measurement_targets = Vec::new();
    for target_id in &classification.dependencies_read {
        let key = target_id.to_ascii_lowercase();
        let Some(obj) = by_id.get(&key) else {
            return Err("impact_target_missing");
        };
        let evidence = build_object_evidence(obj);
        if !evidence.measurements_available {
            unavailable_measurement_targets.push(target_id.clone());
        }
        let is_replacement = replacement_set.contains(&key);
        let (
            role,
            impact_kind,
            geometry_changed,
            attributes_changed,
            changed_attribute_fields,
            rep_step_id,
        ) = if is_replacement {
            if let Some(step) = replacing_step.get(&key) {
                let (kind, geom_changed, attrs_changed, fields) =
                    classify_step_impact(step, context);
                (
                    TargetRole::Replacement,
                    kind,
                    geom_changed,
                    attrs_changed,
                    fields,
                    Some(step.id.clone()),
                )
            } else {
                (
                    TargetRole::Replacement,
                    ImpactKind::GeometryReplacement,
                    true,
                    false,
                    Vec::new(),
                    None,
                )
            }
        } else {
            (
                TargetRole::ReadOnlyDependency,
                ImpactKind::ReadOnly,
                false,
                false,
                Vec::new(),
                None,
            )
        };

        targets.push(TargetImpact {
            object_id: target_id.clone(),
            role,
            impact_kind,
            preserved_identity: true,
            deleted_and_recreated: false,
            geometry_changed,
            exact_geometry_unchanged: !geometry_changed,
            attributes_changed,
            changed_attribute_fields,
            referencing_steps: referencing_steps.get(&key).cloned().unwrap_or_default(),
            replacing_step: rep_step_id,
            evidence,
        });
    }

    let touched: BTreeSet<String> = classification
        .dependencies_read
        .iter()
        .map(|id| id.to_ascii_lowercase())
        .collect();
    let mut protected_set = BTreeSet::new();
    for obj in &inspected_objects {
        if obj.available == Some(false) || obj.code.as_deref() == Some("object_not_found") {
            continue;
        }
        if !touched.contains(&obj.object_id.to_ascii_lowercase()) {
            protected_set.insert(obj.object_id.clone());
        }
    }

    let geometry_impact_present = proposed_outputs.iter().any(|out| out.geometry_changed);
    let document_settings = if batch.steps.len() == 1 {
        crate::document_settings::approval_summary(&batch.steps[0].action, context)?
    } else {
        None
    };
    let report = ImpactReport {
        schema_version: IMPACT_REPORT_SCHEMA_VERSION,
        ticket: ticket.clone(),
        batch_label: batch.label.clone(),
        mode,
        ticket_state: if requires_owner_decision {
            "awaiting_review".to_string()
        } else {
            "approved_unconsumed".to_string()
        },
        approval_granted: false,
        requires_owner_decision,
        publication_callbacks: 0,
        document_undo_steps: 0,
        context: StagedContextSummary {
            document_session: context.document_session.clone(),
            units: context.units.clone(),
            tolerance: context.tolerance,
            undo_top_serial: context.undo_top_serial,
            context_bound: true,
            fingerprint_matched: true,
            raw_fingerprint_exposed: false,
        },
        dependencies_read: classification.dependencies_read,
        read_only_dependencies: classification.read_only_dependencies,
        replacements: classification.replacements,
        new_outputs: classification.new_outputs,
        protected_unaffected: protected_set.into_iter().collect(),
        geometry_impact_present,
        targets,
        proposed_outputs,
        unavailable_measurement_targets,
        document_settings,
    };

    if serde_json::to_vec(&report)
        .map_err(|_| "impact_report_budget")?
        .len()
        > MAX_REPORT_BYTES
    {
        return Err("impact_report_budget");
    }

    Ok(report)
}
