// SPDX-License-Identifier: GPL-3.0-or-later
//! Executing an approved `narwhal.model` batch against `host_document`, through
//! automation_core's modeling Gate (decide -> consume -> publication), as one Undo record.
//!
//! Exact only. Curves and NURBS surfaces are built here with openNURBS (`host_document::build`);
//! solids come from the host's [`Producer`] (the host's exact solid kernel). An op neither can
//! build exactly is refused by name before review ([`unsupported`]) -- never faceted.

use crate::{HostAutomation, HostFacts, Staged, reads};
use narwhal_automation::bevel_edges::{self, BevelEdgePlanRequest, BevelEdgeRef};
use narwhal_automation::document_settings::{self, CurrentDocumentSettings, DocumentSettingsPlan};
pub use narwhal_automation::modeling::BooleanKind;
pub(crate) use narwhal_automation::modeling::transform_matrix;
use narwhal_automation::modeling::{Action, Batch, Step, Ticket};
use narwhal_host_document::{
    BlockDefinition, Document, Id, Layer, Object, SubObjectKind, build, geometry_facts,
};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// An exact analytic solid the native host's kernel must build.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Solid {
    /// MEASURED (ai_modeling._construct): origin corner + size, world axes.
    Box {
        origin: [f64; 3],
        size: [f64; 3],
    },
    Sphere {
        center: [f64; 3],
        radius: f64,
    },
    /// Base centre, radius, height along world +Z.
    Cylinder {
        center: [f64; 3],
        radius: f64,
        height: f64,
    },
    Cone {
        center: [f64; 3],
        radius: f64,
        height: f64,
    },
}

/// A constant fillet or chamfer of one solid. `edges` holds 1-based edge indices of the
/// source's exact shape (sorted, checked against its live revision); `None` is every edge.
#[derive(Clone, Debug, PartialEq)]
pub struct Bevel {
    pub size: f64,
    pub chamfer: bool,
    pub edges: Option<Vec<u32>>,
}

/// A solid the producer built: a document object (any id; it is re-keyed) and its volume
/// as the kernel measured it.
pub struct Produced {
    pub object: Object,
    pub volume: f64,
}

/// The host's exact solid kernel. Implementations must return exact geometry (analytic
/// faces) or a named refusal; never a tessellation.
pub trait Producer {
    fn supports(&self, solid: &str) -> bool;
    fn solid(&mut self, doc: &Document, solid: Solid, layer: Id) -> Result<Produced, &'static str>;
    /// `source` (an object of `doc`, or an unpublished one with an exact master) bevelled.
    /// Offered when `supports("bevel")`.
    fn bevel(
        &mut self,
        _doc: &Document,
        _source: &Object,
        _bevel: &Bevel,
        _layer: Id,
    ) -> Result<Produced, &'static str> {
        Err("native_kernel_operation_unavailable")
    }
    /// A boolean, extrusion, revolution, pipe or loft of resolved sources, built exactly
    /// by the host's recipe kernel. Offered when `supports(op name)`. Returns the object
    /// and whether it measured as an airtight solid (its volume is only meaningful then).
    fn op(
        &mut self,
        _doc: &Document,
        _op: &Op<'_>,
        _layer: Id,
    ) -> Result<(Produced, bool), &'static str> {
        Err("native_kernel_operation_unavailable")
    }
}

/// An exact op over resolved document objects or unpublished intermediates.
pub enum Op<'a> {
    Boolean {
        a: &'a Object,
        b: &'a Object,
        kind: BooleanKind,
    },
    /// `dir` is the full extrusion vector.
    Extrude {
        profile: &'a Object,
        dir: [f64; 3],
        solid: bool,
    },
    /// `profile` is already turned to the start angle; `angle` is the sweep in degrees.
    Revolve {
        profile: &'a Object,
        origin: [f64; 3],
        axis: [f64; 3],
        angle: f64,
        solid: bool,
    },
    Pipe {
        rail: &'a Object,
        radius: f64,
        cap: bool,
    },
    Loft {
        sections: Vec<&'a Object>,
    },
}

/// No solid kernel attached: every solid op is refused by name.
pub struct NoSolids;
impl Producer for NoSolids {
    fn supports(&self, _: &str) -> bool {
        false
    }
    fn solid(&mut self, _: &Document, _: Solid, _: Id) -> Result<Produced, &'static str> {
        Err("native_solid_kernel_unavailable")
    }
}

/// The first op this host cannot build exactly, with its named refusal.
pub(crate) fn unsupported(
    batch: &Batch,
    producer: &dyn Producer,
) -> Option<(&'static str, &'static str)> {
    for step in &batch.steps {
        let op = step.action.op_name();
        let code = match &step.action {
            Action::Circle { .. }
            | Action::Nurbs { .. }
            | Action::NurbsSurface { .. }
            | Action::Transform { .. }
            | Action::Attributes { .. }
            | Action::CreateLayer { .. }
            | Action::CreateGroup { .. }
            | Action::InsertBlock { .. }
            | Action::CreateBlock { .. }
            | Action::DocumentSettings { .. } => continue,
            Action::Box { .. }
            | Action::Sphere { .. }
            | Action::Cylinder { .. }
            | Action::Cone { .. } => {
                if producer.supports(op) {
                    continue;
                }
                "native_solid_kernel_unavailable"
            }
            Action::Bevel { .. }
            | Action::Boolean { .. }
            | Action::Extrude { .. }
            | Action::Revolve { .. }
            | Action::Pipe { .. }
            | Action::Loft { .. }
                if producer.supports(op) =>
            {
                continue;
            }
            // Undo is served by the extension path (see extension.rs) before this check.
            Action::Point { .. } => "native_point_object_unavailable",
            Action::Curve { .. } => "native_interpolated_curve_unavailable",
            _ => "native_kernel_operation_unavailable",
        };
        return Some((op, code));
    }
    None
}

/// The first bevel step that cannot apply to exactly its edges, refused BEFORE review: a
/// revision that is not live, an index the solid does not have, or a tangent chain that a
/// bevel would extend past the requested edges.
pub(crate) fn bevel_refusal(
    auto: &HostAutomation,
    doc: &Document,
    batch: &Batch,
) -> Option<(String, &'static str)> {
    batch.steps.iter().find_map(|step| {
        let Action::Bevel {
            source,
            size,
            chamfer,
            edges,
        } = &step.action
        else {
            return None;
        };
        if batch.steps.iter().any(|s| s.id == *source) {
            return None; // an earlier step: every edge (validate_bevel_step)
        }
        let refusal = plan_bevel(
            doc,
            source,
            *size,
            *chamfer,
            edges.as_deref(),
            auto.revision_witness(doc, source),
        );
        refusal.err().map(|code| (step.id.clone(), code))
    })
}

/// The sorted edge indices (`None`: every edge) of a bevel of document object `source`,
/// planned by automation_core against the object's live revision. An edge reference may carry
/// the shape revision (`narwhal.sub_objects`) or the document revision `witness`
/// (`narwhal_inspect`).
fn plan_bevel(
    doc: &Document,
    source: &str,
    size: f64,
    chamfer: bool,
    edges: Option<&[BevelEdgeRef]>,
    witness: Option<String>,
) -> Result<Option<Vec<u32>>, &'static str> {
    let id = Id::parse_uuid(source)
        .filter(|id| doc.object(*id).is_some())
        .ok_or("object_not_found")?;
    let measured = doc.shape_revision(id).and_then(|revision| {
        let parts = doc.sub_objects(id, SubObjectKind::Edge, 0, 1)?;
        Ok((revision, parts["total"].as_u64().unwrap_or(0) as usize))
    });
    let (shape, edge_count) = measured.map_err(|_| "command_exact_representation_required")?;
    let sent = edges.and_then(|e| e.first()).map(|e| &e.source_revision);
    let current = witness.filter(|w| sent == Some(w)).unwrap_or(shape);
    let plan = bevel_edges::plan_bevel_edges(&BevelEdgePlanRequest {
        source_id: source.to_string(),
        size,
        chamfer,
        tolerance: doc.units().1,
        current_revision: Some(current),
        edge_count,
        available_indices: None,
        edges: edges.map(<[_]>::to_vec),
    })?;
    let Some(indices) = plan["edge_indices"].as_array() else {
        return Ok(None);
    };
    let wanted: Vec<u64> = indices.iter().filter_map(Value::as_u64).collect();
    // A size the kernel cannot build is reported by the build itself.
    if let Ok(reached) = doc.bevel_affected_edges(id, chamfer, size, &wanted)
        && reached.iter().any(|edge| !wanted.contains(edge))
    {
        return Err("bevel_tangent_edges_not_selected");
    }
    Ok(Some(wanted.into_iter().map(|e| e as u32).collect()))
}

pub(crate) fn is_document_settings_refusal(code: &str) -> bool {
    matches!(
        code,
        "unknown_unit_system"
            | "non_unit_placeholder"
            | "custom_units_unsupported"
            | "scale_geometry_required_on_unit_change"
            | "scale_geometry_requires_unit_system"
            | "empty_document_settings_update"
            | "invalid_absolute_tolerance"
            | "invalid_angle_tolerance"
            | "invalid_relative_tolerance"
            | "document_settings_must_be_separate_batch"
    )
}

pub(crate) fn current_document_settings(doc: &Document) -> CurrentDocumentSettings {
    let (units, absolute_tolerance) = doc.units();
    CurrentDocumentSettings {
        unit_system: reads::unit_name(units).to_string(),
        absolute_tolerance,
        angle_tolerance_degrees: doc.angle_tolerance_degrees(),
        relative_tolerance: doc.relative_tolerance(),
    }
}

pub(crate) fn document_settings_refusal(doc: &Document, batch: &Batch) -> Option<&'static str> {
    let [step] = batch.steps.as_slice() else {
        return None;
    };
    if !matches!(step.action, Action::DocumentSettings { .. }) {
        return None;
    }
    document_settings::plan_settings(&step.action, &current_document_settings(doc)).err()
}

/// The layer `id` and its ancestors.
fn layer_chain(doc: &Document, id: Id) -> impl Iterator<Item = &Layer> + Clone {
    std::iter::successors(doc.layer(id), |l| doc.layer(l.parent)).take(64)
}

/// Why an action cannot take this object: a block member, or locked or hidden itself or
/// through its layer.
fn available(doc: &Document, o: &Object) -> Result<(), &'static str> {
    let layers = layer_chain(doc, o.attributes.layer);
    match o.attributes.mode {
        narwhal_host_document::MODE_BLOCK_MEMBER => Err("object_is_block_member"),
        narwhal_host_document::MODE_LOCKED => Err("object_locked"),
        narwhal_host_document::MODE_HIDDEN => Err("object_hidden"),
        _ if layers.clone().any(|l| l.locked) => Err("object_locked"),
        _ if layers.clone().any(|l| !l.visible) => Err("object_hidden"),
        _ => Ok(()),
    }
}

/// The first `attributes` step that cannot write its object, refused before review.
pub(crate) fn attributes_refusal(doc: &Document, batch: &Batch) -> Option<(String, &'static str)> {
    batch.steps.iter().find_map(|step| {
        let Action::Attributes {
            source, layer_id, ..
        } = &step.action
        else {
            return None;
        };
        let check = || {
            let o = Id::parse_uuid(source)
                .and_then(|id| doc.object(id))
                .ok_or("object_not_found")?;
            available(doc, o)?;
            let Some(target) = layer_id else {
                return Ok(());
            };
            let target = Id::parse_uuid(target)
                .filter(|id| doc.layer(*id).is_some())
                .ok_or("layer_not_found")?;
            if layer_chain(doc, target).any(|l| l.locked) {
                return Err("target_layer_locked");
            }
            Ok(())
        };
        check().err().map(|code| (step.id.clone(), code))
    })
}

/// The definition with exactly this name.
fn block_named<'a>(doc: &'a Document, name: &str) -> Option<&'a BlockDefinition> {
    doc.blocks().iter().find(|b| b.name == name)
}

/// Why `create_block` cannot take these names and objects (also run before review).
fn block_plan(doc: &Document, name: &str, object_ids: &[String]) -> Result<Vec<Id>, &'static str> {
    // openNURBS compares definition names without case.
    let folded = name.to_lowercase();
    if doc.blocks().iter().any(|b| b.name.to_lowercase() == folded) {
        return Err("block_name_conflict");
    }
    object_ids
        .iter()
        .map(|requested| {
            let o = Id::parse_uuid(requested)
                .and_then(|id| doc.object(id))
                .ok_or("object_not_found")?;
            available(doc, o)?;
            Ok(o.id)
        })
        .collect()
}

/// A block action refused before review, with the block name it names.
pub(crate) fn block_refusal(doc: &Document, batch: &Batch) -> Option<(&'static str, String)> {
    let [step] = batch.steps.as_slice() else {
        return None;
    };
    match &step.action {
        Action::InsertBlock { definition, .. } => block_named(doc, definition)
            .is_none()
            .then(|| ("block_definition_not_found", definition.clone())),
        Action::CreateBlock {
            name, object_ids, ..
        } => block_plan(doc, name, object_ids)
            .err()
            .map(|code| (code, name.clone())),
        _ => None,
    }
}

fn matrix_rows(m: &[f64; 16]) -> Value {
    json!([m[0..4], m[4..8], m[8..12], m[12..16]])
}

pub(crate) fn summary(batch: &Batch, ds_summary: Option<&Value>) -> Value {
    let mut v = json!({"label": batch.label, "steps": batch.steps.iter().map(|s| json!({
        "id": s.id, "name": s.name, "op": s.action.op_name(), "publish": s.publish,
        "replace": s.replace, "targets": s.action.references()})).collect::<Vec<_>>()});
    if let Some(ds) = ds_summary.filter(|d| !d.is_null()) {
        v["document_settings_summary"] = ds.clone();
    }
    v
}

pub(crate) fn decide_model(
    auto: &mut HostAutomation,
    doc: &mut Document,
    facts: &HostFacts,
    staged: Staged,
    allow: bool,
) -> Result<Value, &'static str> {
    let ticket: Ticket = staged.ticket.ok_or("nothing_pending")?;
    let current = auto.context(doc, facts);
    let (conversation, binding) = auto.conversation();
    let decided = conversation.decide_modeling_with_constraints(
        ticket.clone(),
        binding.clone(),
        current.clone(),
        allow,
        None,
    )?;
    if !allow {
        return Ok(decided);
    }
    let consumed = conversation.consume_modeling_with_constraints(
        ticket.clone(),
        binding.clone(),
        current.clone(),
        None,
    )?;
    let batch: Batch = serde_json::from_value(consumed["batch"].clone())
        .map_err(|_| "modeling_consume_invalid")?;
    let tolerance = current.tolerance;
    let layer = facts.current_layer.ok_or("modeling_context_unavailable")?;
    let undo_name = format!("AI {}", batch.label);
    let before = doc.undo_count();
    let state = doc.edit_state();
    // MEASURED (ai_modeling publish_steps): token = "<conversation>:<serial>".
    let token = format!("{}:{}", ticket.owner.conversation, ticket.serial);
    // The document revision of each bevelled object, for edges read by narwhal_inspect.
    let witnesses: HashMap<String, String> = batch
        .steps
        .iter()
        .filter_map(|s| match &s.action {
            Action::Bevel { source, .. } => {
                Some((source.clone(), auto.revision_witness(doc, source)?))
            }
            _ => None,
        })
        .collect();
    let outcome = run(
        doc,
        auto.producer.as_mut(),
        &batch,
        layer,
        tolerance,
        &undo_name,
        &token,
        &witnesses,
    );
    let (conversation, binding) = auto.conversation();
    match outcome {
        Ok(mut output) => {
            output["units"] = json!(reads::unit_name(doc.units().0));
            output["undo_serial"] = json!(doc.undo_count() as u64);
            match conversation.modeling_publication(ticket, binding, output, false) {
                Ok(v) => {
                    if doc.undo_count() > before {
                        auto.note_published(doc, state);
                    }
                    Ok(v)
                }
                Err(code) => {
                    // The Gate refused the receipt: take the batch back out (one record).
                    if doc.undo_count() > before {
                        let _ = doc.undo();
                    }
                    Err(code)
                }
            }
        }
        Err((code, failed_step)) => {
            let mut output = json!({"code":"modeling_publication_failed","reason":code,"applied":false,
                "rollback_confirmed":true,"retry_safe":false});
            if let Some(step) = failed_step {
                output["failed_step"] = json!(step);
            }
            conversation.modeling_publication(ticket, binding, output, true)
        }
    }
}

type Failure = (&'static str, Option<String>);

/// Build every step (unpublished intermediates stay local), then publish the published
/// steps in ONE transaction. Any failure cancels it: nothing is recorded.
#[allow(clippy::too_many_arguments)]
fn run(
    doc: &mut Document,
    producer: &mut dyn Producer,
    batch: &Batch,
    layer: Id,
    tolerance: f64,
    undo_name: &str,
    token: &str,
    witnesses: &HashMap<String, String>,
) -> Result<Value, Failure> {
    if let [step] = batch.steps.as_slice()
        && matches!(step.action, Action::DocumentSettings { .. })
    {
        return run_document_settings(doc, step, &batch.label, undo_name);
    }
    let mut built: HashMap<String, Built> = HashMap::new();
    // A difference's receipt carries its target's measured volume (automation_core's
    // check that a cylinder cut really removed material).
    let mut source_volumes: HashMap<String, f64> = HashMap::new();
    for step in &batch.steps {
        if let Action::Boolean {
            left,
            kind: BooleanKind::Difference,
            ..
        } = &step.action
        {
            let v = match built.get(left) {
                Some(Built::Object { volume, .. }) => *volume,
                _ => Id::parse_uuid(left)
                    .and_then(|id| doc.object(id))
                    .and_then(|o| o.master.as_ref())
                    .and_then(|m| m.summary.get("volume").and_then(Value::as_f64)),
            };
            if let Some(v) = v {
                source_volumes.insert(step.id.clone(), v);
            }
        }
        let b = construct(doc, producer, step, &built, layer, tolerance, witnesses)
            .map_err(|c| (c, Some(step.id.clone())))?;
        built.insert(step.id.clone(), b);
    }
    let mut created_layer = None;
    let mut block = None;
    let mut created_group = None;
    let mut tx = doc.begin(undo_name);
    let mut objects = Vec::new();
    for step in batch.steps.iter().filter(|s| s.publish) {
        let fail = |c: &'static str| (c, Some(step.id.clone()));
        let b = built
            .remove(&step.id)
            .ok_or(fail("modeling_publication_failed"))?;
        match b {
            Built::Layer(l) => {
                let row = json!({"step":step.id,"layer_id":l.id.to_uuid_string(),"name":l.name,
                    "parent_id": if l.parent == Id::NIL { Value::Null } else { json!(l.parent.to_uuid_string()) },
                    "color":l.color,"visible":l.visible,"locked":l.locked,"inherited_visible":true,
                    "inherited_locked":false,"object_count":0});
                tx.add_layer(l)
                    .map_err(|_| fail("modeling_layer_unverified"))?;
                created_layer = Some(row);
            }
            Built::Group { name, members } => {
                // One record: the group row and every membership (MEASURED receipt shape:
                // ai_modeling._publish_create_group).
                let gid = tx
                    .add_group(&name)
                    .map_err(|_| fail("modeling_group_unverified"))?;
                for m in &members {
                    let mut o = tx
                        .document()
                        .object(*m)
                        .ok_or(fail("object_not_found"))?
                        .clone();
                    o.attributes.groups.push(gid);
                    tx.replace_object(o)
                        .map_err(|_| fail("modeling_group_unverified"))?;
                }
                let actual: Vec<String> = tx
                    .document()
                    .group_members(gid)
                    .iter()
                    .map(Id::to_uuid_string)
                    .collect();
                let expected: Vec<String> = members.iter().map(Id::to_uuid_string).collect();
                let verified = narwhal_automation::group_state::verify_members(expected, actual)
                    .map_err(&fail)?;
                created_group = Some(json!({"step":step.id,"group_id":gid.to_uuid_string(),
                    "identity_scope":"stable_uuid_not_name_or_index","name":name,
                    "member_ids":verified["member_ids"],"member_count":members.len()}));
            }
            Built::Instance { definition, xform } => {
                let id = tx
                    .insert(definition, &xform, layer)
                    .map_err(|_| fail("modeling_block_unverified"))?;
                let stored = tx
                    .document()
                    .object(id)
                    .and_then(|o| o.geometry.instance.clone())
                    .ok_or(fail("modeling_block_unverified"))?;
                let name = tx
                    .document()
                    .block(stored.definition)
                    .ok_or(fail("modeling_block_unverified"))?
                    .name
                    .clone();
                block = Some(json!({"step":step.id,"object_id":id.to_uuid_string(),
                    "definition_id":stored.definition.to_uuid_string(),"definition_name":name,
                    "transform":matrix_rows(&stored.xform)}));
            }
            Built::Definition {
                name,
                base,
                members,
            } => {
                let (definition, instance) = tx
                    .create_block(&name, base, &members)
                    .map_err(|_| fail("modeling_block_unverified"))?;
                let document = tx.document();
                let stored = document
                    .block(definition)
                    .ok_or(fail("modeling_block_unverified"))?;
                let placed = document
                    .object(instance)
                    .and_then(|o| o.geometry.instance.clone())
                    .ok_or(fail("modeling_block_unverified"))?;
                block = Some(
                    json!({"step":step.id,"definition_id":definition.to_uuid_string(),
                    "name":stored.name,
                    "member_ids":stored.members.iter().map(Id::to_uuid_string).collect::<Vec<_>>(),
                    "member_count":stored.members.len(),"instance_id":instance.to_uuid_string(),
                    "base_point":base,"transform":matrix_rows(&placed.xform)}),
                );
            }
            Built::Object {
                object,
                closed,
                volume,
            } => {
                // MEASURED: every published object carries NarwhalAI.Component/Batch.
                let mut object = tag(tx.document(), &object, &step.name, token).map_err(fail)?;
                let id = match &step.replace {
                    Some(target) => {
                        let target = Id::parse_uuid(target).ok_or(fail("replacement_changed"))?;
                        tx.document()
                            .object(target)
                            .ok_or(fail("replacement_changed"))?;
                        object.id = target;
                        tx.replace_object(object.clone())
                            .map_err(|_| fail("replacement_failed"))?;
                        target
                    }
                    None => tx
                        .add_object(object.clone())
                        .map_err(|_| fail("modeling_publication_failed"))?,
                };
                let stored = tx
                    .document()
                    .object(id)
                    .ok_or(fail("modeling_publication_failed"))?;
                let mut row = fact(tx.document(), step, stored, closed, volume).map_err(fail)?;
                if let Some(v) = source_volumes.get(&step.id) {
                    row["source_volume"] = json!(v);
                }
                objects.push(row);
            }
        }
    }
    tx.commit();
    let mut output = json!({"applied":true,"label":batch.label,"objects":objects,
        "undo":undo_name,"assembly":objects.len() > 1,"visual_quality_evaluated":false});
    if let Some(layer) = created_layer {
        output["layer"] = layer;
    }
    if let Some(group) = created_group {
        output["group"] = group;
    }
    if let Some(block) = block {
        output["block"] = block;
    }
    Ok(output)
}

#[allow(clippy::too_many_arguments)]
fn document_settings_receipt(
    step_id: &str,
    label: &str,
    undo_name: &str,
    scale_geometry: Option<bool>,
    plan: &DocumentSettingsPlan,
    applied_factor: f64,
    scaled_object_count: u64,
    scaled_master_count: u64,
    after: &CurrentDocumentSettings,
) -> Value {
    let canon_after = document_settings::canonical_unit_system(&after.unit_system)
        .unwrap_or(after.unit_system.as_str());
    let canon_before = document_settings::canonical_unit_system(&plan.current_unit_system)
        .unwrap_or(plan.current_unit_system.as_str());
    json!({
        "applied": true,
        "label": label,
        "objects": [],
        "document_settings": {
            "step": step_id,
            "unit_system": canon_after,
            "previous_unit_system": canon_before,
            "unit_changed": plan.unit_changed,
            "scale_geometry": scale_geometry,
            "geometry_scaled": plan.will_scale_geometry,
            "scale_factor": applied_factor,
            "scaled_object_count": scaled_object_count,
            "scaled_master_count": scaled_master_count,
            "absolute_tolerance": after.absolute_tolerance,
            "angle_tolerance_degrees": after.angle_tolerance_degrees,
            "relative_tolerance": after.relative_tolerance,
        },
        "units": after.unit_system,
        "undo": undo_name,
        "visual_quality_evaluated": false,
    })
}

fn run_document_settings(
    doc: &mut Document,
    step: &Step,
    label: &str,
    undo_name: &str,
) -> Result<Value, Failure> {
    let fail = |c: &'static str| (c, Some(step.id.clone()));
    let Action::DocumentSettings { scale_geometry, .. } = step.action else {
        return Err(fail("invalid_modeling_step"));
    };
    let current = current_document_settings(doc);
    let plan = document_settings::plan_settings(&step.action, &current).map_err(&fail)?;
    let target_unit_code = if plan.unit_changed {
        Some(
            reads::unit_code(&plan.target_unit_system)
                .ok_or_else(|| fail("unknown_unit_system"))?,
        )
    } else {
        None
    };
    let (scaled_object_count, scaled_master_count, had_master_ids): (u64, u64, Vec<Id>) =
        if plan.will_scale_geometry {
            let ids: Vec<Id> = doc
                .objects()
                .filter(|o| o.master.is_some())
                .map(|o| o.id)
                .collect();
            (doc.object_ids().len() as u64, ids.len() as u64, ids)
        } else {
            (0, 0, Vec::new())
        };

    let mut tx = doc.begin(undo_name);
    let applied_factor = tx
        .set_document_settings(
            target_unit_code,
            plan.will_scale_geometry,
            Some(plan.expected_absolute_tolerance),
            Some(plan.expected_angle_tolerance_degrees),
            Some(plan.expected_relative_tolerance),
        )
        .map_err(|_| {
            fail(if plan.will_scale_geometry {
                "exact_master_scaling_failed"
            } else {
                "modeling_publication_failed"
            })
        })?;
    if plan.will_scale_geometry
        && had_master_ids
            .iter()
            .any(|id| tx.document().object(*id).is_none_or(|o| o.master.is_none()))
    {
        return Err(fail("exact_master_scaling_failed"));
    }
    let after = current_document_settings(tx.document());
    let output = document_settings_receipt(
        &step.id,
        label,
        undo_name,
        scale_geometry,
        &plan,
        applied_factor,
        scaled_object_count,
        scaled_master_count,
        &after,
    );
    document_settings::check_receipt_fields(&step.id, &step.action, &output).map_err(&fail)?;
    tx.commit();
    Ok(output)
}

pub(crate) fn tag(
    doc: &Document,
    object: &Object,
    component: &str,
    token: &str,
) -> Result<Object, &'static str> {
    let o = doc
        .object_with_geometry_user_string(object, "NarwhalAI.Component", Some(component))
        .map_err(|_| "modeling_publication_failed")?;
    doc.object_with_geometry_user_string(&o, "NarwhalAI.Batch", Some(token))
        .map_err(|_| "modeling_publication_failed")
}

#[allow(clippy::large_enum_variant)] // short-lived, one per executed call
enum Built {
    Object {
        object: Object,
        closed: Option<bool>,
        volume: Option<f64>,
    },
    Layer(Layer),
    Instance {
        definition: Id,
        xform: [f64; 16],
    },
    Definition {
        name: String,
        base: [f64; 3],
        members: Vec<Id>,
    },
    /// automation_core::group_state::creation's plan: name and member ids.
    Group {
        name: String,
        members: Vec<Id>,
    },
}

/// MEASURED: inspect_geometry's receipt facts, measured on the stored object.
fn fact(
    doc: &Document,
    step: &Step,
    o: &Object,
    closed: Option<bool>,
    volume: Option<f64>,
) -> Result<Value, &'static str> {
    let bytes = doc
        .geometry_archive(o.id)
        .map_err(|_| "modeling_receipt_invalid")?;
    let (mut bbox, _faces, solid) =
        geometry_facts(&bytes).map_err(|_| "modeling_receipt_invalid")?;
    // A kernel solid (it reports a volume) is measured on its exact OCCT master, as the
    // reference measures the geometry and not its display proxy: a NURBS sphere proxy's
    // openNURBS box is its control hull (MEASURED: y -1.46..5.46 for r=2 at y=2).
    if volume.is_some()
        && let Ok(exact) = doc.exact_bounds(o.id)
    {
        bbox = exact;
    }
    let mut row = json!({"step":step.id,"object_id":o.id.to_uuid_string(),"name":o.attributes.name,
        "valid":true,"type":reads::storage_type(&o.geometry.class),
        "bounds":[[bbox[0],bbox[1],bbox[2]],[bbox[3],bbox[4],bbox[5]]],
        "solid":solid,"airtight":solid,
        "attributes":{"layer_id":o.attributes.layer.to_uuid_string(),"visible":o.attributes.visible,
            "color":o.attributes.color,
            "user_text":o.attributes.user_strings.iter().map(|(k,v)|(k.clone(),json!(v))).collect::<Map<String,Value>>(),
            "color_source": if o.attributes.color_source == 1 { "ObjectColorSource.ColorFromObject" } else { "ObjectColorSource.ColorFromLayer" }}});
    if let Some(c) = closed {
        row["closed"] = json!(c);
    }
    if let Some(v) = volume {
        row["volume"] = json!(v);
    }
    if matches!(step.action, Action::Bevel { .. }) {
        // Read back from the stored recipe and master, not from the request.
        let recipe: Value = o
            .geometry
            .recipe()
            .and_then(|r| serde_json::from_str(r).ok())
            .ok_or("modeling_bevel_recipe_unverified")?;
        let master = o.master.as_ref().ok_or("modeling_solid_unverified")?;
        row["recipe_kind"] = recipe["kind"].clone();
        row["bevel_edges"] = recipe["edges"].clone();
        row["face_types"] = master.summary["face_types"].clone();
    }
    Ok(row)
}

fn resolve<'a>(
    doc: &'a Document,
    built: &'a HashMap<String, Built>,
    source: &str,
) -> Result<Source<'a>, &'static str> {
    if let Some(b) = built.get(source) {
        return match b {
            Built::Object { object, .. } => Ok(Source::Intermediate(object)),
            Built::Layer(_)
            | Built::Group { .. }
            | Built::Instance { .. }
            | Built::Definition { .. } => Err("curve_source_required"),
        };
    }
    let id = Id::parse_uuid(source).ok_or("object_not_found")?;
    doc.object(id)
        .map(Source::Document)
        .ok_or("object_not_found")
}

enum Source<'a> {
    Document(&'a Object),
    Intermediate(&'a Object),
}

impl<'a> Source<'a> {
    fn object(&self) -> &'a Object {
        match self {
            Source::Document(o) | Source::Intermediate(o) => o,
        }
    }
}

/// A kernel op's result as a new batch object on the batch layer, its volume reported
/// only when it measured as an airtight solid.
fn kernel_op(
    doc: &Document,
    producer: &mut dyn Producer,
    op: &Op<'_>,
    layer: Id,
    named: &dyn Fn(Object, Option<bool>, Option<f64>) -> Built,
) -> Result<Built, &'static str> {
    let (Produced { object, volume }, solid) = producer.op(doc, op, layer)?;
    if solid && !(volume.is_finite() && volume > 0.0) {
        return Err("modeling_solid_unverified");
    }
    Ok(named(object, None, solid.then_some(volume)))
}

fn construct(
    doc: &Document,
    producer: &mut dyn Producer,
    step: &Step,
    built: &HashMap<String, Built>,
    layer: Id,
    tolerance: f64,
    witnesses: &HashMap<String, String>,
) -> Result<Built, &'static str> {
    let named = |mut object: Object, closed: Option<bool>, volume: Option<f64>| {
        object.attributes.name = step.name.clone();
        Built::Object {
            object,
            closed,
            volume,
        }
    };
    let new = |bytes| {
        doc.new_object(bytes, layer)
            .map_err(|_| "modeling_publication_failed")
    };
    Ok(match &step.action {
        Action::Circle { center, radius } => {
            named(new(circle(*center, *radius)?)?, Some(true), None)
        }
        Action::Nurbs {
            degree,
            points,
            knots,
            closed,
        } => {
            let order = *degree as i32 + 1;
            let cv: Vec<f64> = points.iter().flatten().copied().collect();
            let bytes = build::nurbs_curve(3, true, order, points.len() as i32, &cv, knots)
                .map_err(|_| "modeling_curve_unverified")?;
            // MEASURED: `bool(curve.IsClosed) != action['closed']` refuses.
            let is_closed = curve_closed(*degree, points, knots, tolerance);
            if is_closed != *closed {
                return Err("modeling_curve_unverified");
            }
            named(new(bytes)?, Some(is_closed), None)
        }
        Action::NurbsSurface {
            degree_u,
            degree_v,
            points,
            knots_u,
            knots_v,
        } => {
            let (nu, nv) = (points.len(), points.first().map_or(0, |r| r.len()));
            let cv: Vec<f64> = points.iter().flatten().flatten().copied().collect();
            // MEASURED: the full knot vectors arrive; openNURBS omits the two end knots.
            let trim = |k: &Vec<f64>| {
                if k.len() >= 2 {
                    k[1..k.len() - 1].to_vec()
                } else {
                    Vec::new()
                }
            };
            let bytes = build::nurbs_surface(
                true,
                [*degree_u as i32 + 1, *degree_v as i32 + 1],
                [nu as i32, nv as i32],
                &cv,
                &trim(knots_u),
                &trim(knots_v),
            )
            .map_err(|_| "invalid_nurbs_surface_sdk")?;
            named(new(bytes)?, None, None)
        }
        Action::Box { origin, size } => solid(
            doc,
            producer,
            step,
            Solid::Box {
                origin: *origin,
                size: *size,
            },
            layer,
        )?,
        Action::Sphere { center, radius } => solid(
            doc,
            producer,
            step,
            Solid::Sphere {
                center: *center,
                radius: *radius,
            },
            layer,
        )?,
        Action::Cylinder {
            center,
            radius,
            height,
        } => solid(
            doc,
            producer,
            step,
            Solid::Cylinder {
                center: *center,
                radius: *radius,
                height: *height,
            },
            layer,
        )?,
        Action::Cone {
            center,
            radius,
            height,
        } => solid(
            doc,
            producer,
            step,
            Solid::Cone {
                center: *center,
                radius: *radius,
                height: *height,
            },
            layer,
        )?,
        Action::Transform {
            source,
            translation,
            scale,
            center,
            rotation_degrees,
            axis,
        } => {
            let m = transform_matrix(*translation, *scale, *center, *rotation_degrees, *axis);
            // Exact: openNURBS transforms the curve/surface/brep itself and an OCCT master
            // moves by OCCT with its recipe's xform composed (gate 5). An earlier step's
            // unpublished intermediate (#1598) moves the same way from its own archive.
            let copy = match resolve(doc, built, source)? {
                Source::Document(src) => {
                    let moved = doc
                        .transformed_object(src.id, &m)
                        .map_err(|_| "analytic_master_transform_unavailable")?;
                    let mut copy = doc
                        .duplicate_object(src.id)
                        .map_err(|_| "modeling_publication_failed")?;
                    copy.geometry = moved.geometry;
                    copy.master = moved.master;
                    copy
                }
                Source::Intermediate(src) => {
                    let mut moved = doc
                        .move_source_of(src)
                        .and_then(|s| s.transformed(&m))
                        .map_err(|_| "analytic_master_transform_unavailable")?;
                    moved.id = Id::new_random();
                    moved
                }
            };
            let volume = None;
            let closed = closed_of(&copy);
            named(copy, closed, volume)
        }
        Action::Attributes {
            source,
            name,
            layer_id,
            color,
            visible,
            user_text,
        } => {
            // Batch validation refuses an earlier step here before staging
            // (attributes_require_existing_replacement); this is the backstop.
            let Source::Document(src) = resolve(doc, built, source)? else {
                return Err("attributes_require_existing_replacement");
            };
            let mut copy = doc
                .duplicate_object(src.id)
                .map_err(|_| "modeling_publication_failed")?;
            copy.attributes.name = name.clone().unwrap_or_else(|| src.attributes.name.clone());
            if let Some(l) = layer_id {
                copy.attributes.layer = Id::parse_uuid(l)
                    .filter(|l| doc.layer(*l).is_some())
                    .ok_or("layer_not_found")?;
            }
            if let Some(rgb) = color {
                copy.attributes.color = [rgb[0], rgb[1], rgb[2], 255];
                copy.attributes.color_source = 1;
            }
            if let Some(v) = visible {
                copy.attributes.visible = *v;
            }
            // openNURBS compares user text keys without case: two spellings of one key
            // would be merged in the saved file, so the written one takes its place.
            for (key, value) in user_text.iter().flatten() {
                let folded = key.to_lowercase();
                let list = &mut copy.attributes.user_strings;
                let at = list.iter().position(|(k, _)| k.to_lowercase() == folded);
                list.retain(|(k, _)| k.to_lowercase() != folded);
                if let Some(v) = value {
                    let at = at.unwrap_or(list.len()).min(list.len());
                    list.insert(at, (key.clone(), v.clone()));
                }
            }
            let closed = closed_of(&copy);
            Built::Object {
                object: copy,
                closed,
                volume: None,
            }
        }
        Action::Bevel {
            source,
            size,
            chamfer,
            edges,
        } => {
            let (src, edges) = match resolve(doc, built, source)? {
                Source::Document(o) => {
                    // Checked again on the document the batch is applied to.
                    let (edges, witness) = (edges.as_deref(), witnesses.get(source).cloned());
                    (o, plan_bevel(doc, source, *size, *chamfer, edges, witness)?)
                }
                Source::Intermediate(o) => (o, None),
            };
            let bevel = Bevel {
                size: *size,
                chamfer: *chamfer,
                edges,
            };
            let Produced { object, volume } = producer.bevel(doc, src, &bevel, layer)?;
            if !volume.is_finite() || volume <= 0.0 {
                return Err("modeling_solid_unverified");
            }
            // The result keeps the source's layer, colour and user text.
            let mut result = match doc.object(src.id) {
                Some(_) => doc
                    .duplicate_object(src.id)
                    .map_err(|_| "modeling_publication_failed")?,
                None => src.clone(),
            };
            result.id = Id::new_random();
            result.geometry = object.geometry;
            result.master = object.master;
            named(result, None, Some(volume))
        }
        Action::Boolean { left, right, kind } => {
            let (a, b) = (resolve(doc, built, left)?, resolve(doc, built, right)?);
            let op = Op::Boolean {
                a: a.object(),
                b: b.object(),
                kind: *kind,
            };
            kernel_op(doc, producer, &op, layer, &named)?
        }
        Action::Extrude {
            source,
            distance,
            direction,
            solid,
        } => {
            let n = direction.iter().map(|v| v * v).sum::<f64>().sqrt();
            if !(n.is_finite() && n > 0.0 && distance.is_finite() && *distance != 0.0) {
                return Err("invalid_arguments");
            }
            let dir = direction.map(|v| v / n * distance);
            let src = resolve(doc, built, source)?;
            let op = Op::Extrude {
                profile: src.object(),
                dir,
                solid: *solid,
            };
            kernel_op(doc, producer, &op, layer, &named)?
        }
        Action::Revolve {
            source,
            axis_start,
            axis_end,
            start_degrees,
            end_degrees,
            solid,
        } => {
            let axis = [0, 1, 2].map(|k| axis_end[k] - axis_start[k]);
            let angle = end_degrees - start_degrees;
            if !(angle > 0.0 && angle <= 360.0) || axis.iter().all(|v| *v == 0.0) {
                return Err("invalid_arguments");
            }
            let src = resolve(doc, built, source)?;
            // The sweep from `start` is the profile turned exactly by `start` about the
            // same axis (openNURBS transforms its CVs), then revolved by `angle`.
            let turned;
            let profile = if start_degrees.abs() > 1e-12 {
                let m = transform_matrix([0.0; 3], [1.0; 3], *axis_start, *start_degrees, axis);
                turned = match &src {
                    Source::Document(o) => doc.transformed_object(o.id, &m),
                    Source::Intermediate(o) => {
                        doc.move_source_of(o).and_then(|s| s.transformed(&m))
                    }
                }
                .map_err(|_| "analytic_master_transform_unavailable")?;
                &turned
            } else {
                src.object()
            };
            let op = Op::Revolve {
                profile,
                origin: *axis_start,
                axis,
                angle,
                solid: *solid,
            };
            kernel_op(doc, producer, &op, layer, &named)?
        }
        Action::Pipe {
            source,
            radius,
            cap,
        } => {
            let src = resolve(doc, built, source)?;
            let op = Op::Pipe {
                rail: src.object(),
                radius: *radius,
                cap: *cap,
            };
            kernel_op(doc, producer, &op, layer, &named)?
        }
        Action::Loft { sections } => {
            let resolved = sections
                .iter()
                .map(|s| resolve(doc, built, s))
                .collect::<Result<Vec<_>, _>>()?;
            let op = Op::Loft {
                sections: resolved.iter().map(Source::object).collect(),
            };
            kernel_op(doc, producer, &op, layer, &named)?
        }
        Action::CreateLayer {
            name,
            parent_id,
            color,
        } => {
            let parent = match parent_id {
                Some(p) => Id::parse_uuid(p)
                    .filter(|p| doc.layer(*p).is_some())
                    .ok_or("layer_not_found")?,
                None => Id::NIL,
            };
            if doc
                .layers()
                .iter()
                .any(|l| l.parent == parent && l.name.eq_ignore_ascii_case(name))
            {
                return Err("layer_name_conflict");
            }
            let c = color.unwrap_or([255, 255, 255]);
            Built::Layer(Layer {
                id: Id::new_random(),
                name: name.clone(),
                parent,
                color: [c[0], c[1], c[2], 255],
                visible: true,
                locked: false,
                plot_color: None,
                plot_weight: 0.0,
            })
        }
        Action::InsertBlock {
            definition,
            point,
            rotation_degrees,
            axis,
            scale,
        } => Built::Instance {
            definition: block_named(doc, definition)
                .ok_or("block_definition_not_found")?
                .id,
            xform: transform_matrix(*point, *scale, [0.0; 3], *rotation_degrees, *axis),
        },
        Action::CreateBlock {
            name,
            object_ids,
            base_point,
        } => Built::Definition {
            name: name.clone(),
            base: *base_point,
            members: block_plan(doc, name, object_ids)?,
        },
        Action::CreateGroup { object_ids, name } => {
            let (name, members) = group_plan(doc, object_ids, name.clone())?;
            Built::Group { name, members }
        }
        _ => return Err("native_kernel_operation_unavailable"),
    })
}

fn closed_of(_o: &Object) -> Option<bool> {
    // Closure is reported only where this crate built the curve and knows it exactly.
    None
}

fn solid(
    doc: &Document,
    producer: &mut dyn Producer,
    step: &Step,
    s: Solid,
    layer: Id,
) -> Result<Built, &'static str> {
    let Produced { mut object, volume } = producer.solid(doc, s, layer)?;
    object.id = Id::new_random();
    object.attributes.layer = layer;
    object.attributes.name = step.name.clone();
    if !volume.is_finite() || volume <= 0.0 {
        return Err("modeling_solid_unverified");
    }
    Ok(Built::Object {
        object,
        closed: None,
        volume: Some(volume),
    })
}

/// Rational quadratic circle in the world XY plane through `center`, 9 CVs, corner weights
/// sqrt(2)/2, domain = arc length (as the reference application builds it; the native host's geom.rs too).
pub(crate) fn circle(c: [f64; 3], r: f64) -> Result<std::sync::Arc<[u8]>, &'static str> {
    frame_circle(c, r, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
}

pub(crate) fn frame_circle(
    c: [f64; 3],
    r: f64,
    x: [f64; 3],
    y: [f64; 3],
) -> Result<std::sync::Arc<[u8]>, &'static str> {
    if !(r.is_finite() && r > 0.0) {
        return Err("modeling_curve_unverified");
    }
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let dirs: [(f64, f64, f64); 9] = [
        (1.0, 0.0, 1.0),
        (1.0, 1.0, w),
        (0.0, 1.0, 1.0),
        (-1.0, 1.0, w),
        (-1.0, 0.0, 1.0),
        (-1.0, -1.0, w),
        (0.0, -1.0, 1.0),
        (1.0, -1.0, w),
        (1.0, 0.0, 1.0),
    ];
    let mut cv = Vec::with_capacity(36);
    for (a, b, wt) in dirs {
        for k in 0..3 {
            cv.push((c[k] + r * (a * x[k] + b * y[k])) * wt);
        }
        cv.push(wt);
    }
    let q = r * std::f64::consts::FRAC_PI_2;
    let knots = [
        0.0,
        0.0,
        q,
        q,
        2.0 * q,
        2.0 * q,
        3.0 * q,
        3.0 * q,
        4.0 * q,
        4.0 * q,
    ];
    build::nurbs_curve(3, true, 3, 9, &cv, &knots).map_err(|_| "modeling_curve_unverified")
}

/// Exact degree-1 polyline curve (lines, rectangles): domain = arc length.
pub(crate) fn polyline(points: &[[f64; 3]]) -> Result<std::sync::Arc<[u8]>, &'static str> {
    let mut cv = Vec::new();
    let mut knots = vec![0.0];
    let mut t = 0.0;
    for (i, p) in points.iter().enumerate() {
        cv.extend_from_slice(p);
        if i > 0 {
            let q = points[i - 1];
            t += ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
            knots.push(t);
        }
    }
    build::nurbs_curve(3, false, 2, points.len() as i32, &cv, &knots)
        .map_err(|_| "modeling_curve_unverified")
}

/// IsClosed for the given homogeneous control net: start and end points (de Boor at the
/// domain ends) coincide within tolerance.
#[allow(clippy::needless_range_loop)]
fn curve_closed(degree: usize, points: &[[f64; 4]], knots: &[f64], tolerance: f64) -> bool {
    let order = degree + 1;
    let n = points.len();
    if knots.len() != order + n - 2 || n < order {
        return false;
    }
    // Full knot vector: openNURBS omits one superfluous knot at each end.
    let mut full = Vec::with_capacity(knots.len() + 2);
    full.push(knots[0]);
    full.extend_from_slice(knots);
    full.push(knots[knots.len() - 1]);
    let (t0, t1) = (knots[degree - 1], knots[n - 1]);
    let eval = |t: f64| -> [f64; 3] {
        let mut span = degree;
        while span + 1 < n && full[span + 1] <= t {
            span += 1;
        }
        if t >= t1 {
            span = n - 1;
        }
        let mut d: Vec<[f64; 4]> = (0..=degree).map(|j| points[span - degree + j]).collect();
        for r in 1..=degree {
            for j in (r..=degree).rev() {
                let i = span - degree + j;
                let denom = full[i + degree + 1 - r] - full[i];
                let a = if denom.abs() < 1e-300 {
                    0.0
                } else {
                    (t - full[i]) / denom
                };
                for k in 0..4 {
                    d[j][k] = (1.0 - a) * d[j - 1][k] + a * d[j][k];
                }
            }
        }
        let p = d[degree];
        [p[0] / p[3], p[1] / p[3], p[2] / p[3]]
    };
    let (a, b) = (eval(t0), eval(t1));
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
        <= tolerance.max(1e-12)
}

/// MEASURED (ai_modeling transform): Translation * Rotation(about axis through centre) *
/// Scale(about centre, world-Z plane). Row-major 4x4.
/// automation_core's create_group policy (the Blender path's `validate_create_group`) on
/// this document: explicit existing unlocked objects on available layers, 1-64 members, a
/// free case-folded name (or the next `GroupN`).
fn group_plan(
    doc: &Document,
    object_ids: &[String],
    name: Option<String>,
) -> Result<(String, Vec<Id>), &'static str> {
    use narwhal_automation::group_state::{Member, Row, creation};
    use narwhal_automation::workspace::LayerRow;
    let groups: Vec<Row> = doc
        .groups()
        .iter()
        .enumerate()
        .map(|(index, g)| Row {
            id: g.id.to_uuid_string(),
            name: g.name.clone(),
            index,
        })
        .collect();
    let objects: Vec<Member> = object_ids
        .iter()
        .map(|requested| {
            let o = Id::parse_uuid(requested).and_then(|id| doc.object(id));
            Member {
                requested_id: requested.clone(),
                object_id: o.map(|o| o.id.to_uuid_string()),
                locked: o.is_some_and(|o| {
                    o.attributes.mode == narwhal_host_document::MODE_LOCKED
                        || o.attributes.mode == narwhal_host_document::MODE_BLOCK_MEMBER
                }),
                layer_id: o.map(|o| o.attributes.layer.to_uuid_string()),
            }
        })
        .collect();
    let layers: Vec<LayerRow> = doc
        .layers()
        .iter()
        .map(|l| LayerRow {
            id: l.id.to_uuid_string(),
            parent_id: (l.parent != Id::NIL).then(|| l.parent.to_uuid_string()),
            visible: l.visible,
            locked: l.locked,
        })
        .collect();
    let plan = creation(
        groups,
        objects,
        layers,
        name,
        Id::new_random().to_uuid_string(),
    )?;
    let name = plan["name"]
        .as_str()
        .ok_or("modeling_group_unverified")?
        .to_string();
    let members = plan["member_ids"]
        .as_array()
        .ok_or("modeling_group_unverified")?
        .iter()
        .map(|v| {
            v.as_str()
                .and_then(Id::parse_uuid)
                .ok_or("modeling_group_unverified")
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((name, members))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transform_matrix_moves_scales_and_rotates_about_the_centre() {
        let m = transform_matrix([10.0, 0.0, 0.0], [1.0; 3], [0.0; 3], 0.0, [0.0, 0.0, 1.0]);
        assert_eq!(m[3], 10.0);
        let m = transform_matrix(
            [0.0; 3],
            [2.0, 2.0, 2.0],
            [1.0, 1.0, 1.0],
            0.0,
            [0.0, 0.0, 1.0],
        );
        // (1,1,1) is fixed, (2,1,1) -> (3,1,1)
        assert_eq!(m[0] * 2.0 + m[3] + m[1] + m[2], 3.0);
        let m = transform_matrix([0.0; 3], [1.0; 3], [0.0; 3], 90.0, [0.0, 0.0, 1.0]);
        // x axis -> y axis
        assert!((m[4] - 1.0).abs() < 1e-15 && m[0].abs() < 1e-15);
    }

    #[test]
    fn closure_is_measured_from_the_control_net() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let pts = [
            [1.0, 0.0, 0.0, 1.0],
            [w, w, 0.0, w],
            [0.0, 1.0, 0.0, 1.0],
            [-w, w, 0.0, w],
            [-1.0, 0.0, 0.0, 1.0],
            [-w, -w, 0.0, w],
            [0.0, -1.0, 0.0, 1.0],
            [w, -w, 0.0, w],
            [1.0, 0.0, 0.0, 1.0],
        ];
        let k = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
        assert!(curve_closed(2, &pts, &k, 1e-9));
        let open = [
            [0.0, 0.0, 0.0, 1.0],
            [1.0, 1.0, 0.0, 1.0],
            [2.0, 0.0, 0.0, 1.0],
        ];
        assert!(!curve_closed(2, &open, &[0.0, 0.0, 1.0, 1.0], 1e-9));
    }

    #[test]
    fn document_settings_refusal_and_receipt_roundtrip_match_policy() {
        for code in [
            "unknown_unit_system",
            "non_unit_placeholder",
            "custom_units_unsupported",
            "scale_geometry_required_on_unit_change",
            "scale_geometry_requires_unit_system",
            "empty_document_settings_update",
            "invalid_absolute_tolerance",
            "invalid_angle_tolerance",
            "invalid_relative_tolerance",
            "document_settings_must_be_separate_batch",
        ] {
            assert!(is_document_settings_refusal(code), "{code}");
        }
        assert!(!is_document_settings_refusal("invalid_modeling_batch"));
        assert!(!is_document_settings_refusal("invalid_arguments"));

        let action = Action::DocumentSettings {
            unit_system: Some("Inches".into()),
            scale_geometry: Some(true),
            absolute_tolerance: None,
            angle_tolerance_degrees: Some(0.5),
            relative_tolerance: Some(0.005),
        };
        let current = CurrentDocumentSettings {
            unit_system: "Millimeters".into(),
            absolute_tolerance: 0.01,
            angle_tolerance_degrees: 1.0,
            relative_tolerance: 0.01,
        };
        let plan = document_settings::plan_settings(&action, &current).unwrap();
        let after = CurrentDocumentSettings {
            unit_system: plan.target_unit_system.clone(),
            absolute_tolerance: plan.expected_absolute_tolerance,
            angle_tolerance_degrees: plan.expected_angle_tolerance_degrees,
            relative_tolerance: plan.expected_relative_tolerance,
        };
        let receipt = document_settings_receipt(
            "ds",
            "Units",
            "AI Units",
            Some(true),
            &plan,
            plan.scale_factor,
            2,
            0,
            &after,
        );
        let ctx = narwhal_automation::modeling::Context {
            document_session: "s".into(),
            fingerprint: "a".repeat(64),
            units: "Millimeters".into(),
            tolerance: 0.01,
            command_idle: true,
            undo_ready: true,
            layer_available: true,
            undo_top_serial: 0,
        };
        document_settings::check_receipt("ds", &action, &receipt, &ctx).unwrap();

        let mut forged = receipt.clone();
        forged["document_settings"]["geometry_scaled"] = json!(false);
        assert_eq!(
            document_settings::check_receipt("ds", &action, &forged, &ctx),
            Err("modeling_document_settings_unverified")
        );
    }
}
