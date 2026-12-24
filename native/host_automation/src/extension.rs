// SPDX-License-Identifier: GPL-3.0-or-later
//! EXTENSION ops the Blender path does not serve yet, to the specs in the AI/MCP issues:
//!
//! * `undo` / `redo` (#1038): single-step batch `{op:"undo"|"redo"}`, publish=true,
//!   replace=null (Undo's measured batch shape). Local approval is the explicit request;
//!   only the latest record THIS session published (undo) or undid (redo) may be stepped,
//!   and only while the document has not changed since. MEASURED difference: the Blender
//!   MCP path refuses every external undo (`undo_requires_explicit_request_and_latest_ai_record`,
//!   because only an in-app turn can set the Gate's undo intent).
//! * `undo_to` (#1258): `{op:"undo_to", step_id}`, publish=true, replace=null. Undo or Redo to a
//!   `narwhal.history` step, over records this session published only; all steps or none.
//! * `delete` (#1037): `{op:"delete", sources:[uuid,...]}` 1-64 distinct non-nil UUIDs,
//!   publish=false, replace=null. Locked objects (object or effective layer) refused by name.
//! * `ungroup` (OURS, the reference application's Ungroup): `{op:"ungroup", sources:[uuid,...]}` 1-64 distinct
//!   objects, publish=false, replace=null. Each leaves every group it is in, in one Undo
//!   record; locked objects (`object_locked`) and objects in no group (`object_not_grouped`)
//!   are refused before review. Groups left empty stay in the table (as the reference application keeps them
//!   until purged). Local approval: the card lists every object and the groups it leaves.
//! * `command` (#1044): `{op:"command", name, options:{}, points:[[x,y,z]...], objects:[uuid...]}`
//!   runs an allowlisted command through the SAME command_core session engine the host's
//!   command line runs, inside one Undo record. Any prompt typed input does not answer aborts
//!   (`command_input_incomplete`) instead of waiting.
//! * `narwhal.save` / `narwhal.save_result` (#1047): save to the document's current path after
//!   local confirmation; untitled documents are refused; no paths cross the channel.

use crate::exec::{Solid, frame_circle, polyline};
use crate::reads::is_uuid;
use crate::{HostAutomation, HostFacts, Review, ReviewKind, Staged};
use narwhal_command_core::catalog::{Catalog, Executor, HostFacts as CatalogFacts};
use narwhal_command_core::engine::{
    CommandId, Input, Outcome as CmdOutcome, Payload, Session, Transition,
};
use narwhal_command_core::protocol::{CPlane, Context as CmdContext};
use narwhal_host_document::{Document, Id};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The commands `{op:"command"}` may run: fully typed inputs, no interactive picking.
pub const COMMAND_ALLOWLIST: [CommandId; 6] = [
    CommandId::Line,
    CommandId::Circle,
    CommandId::Rectangle,
    CommandId::Box,
    CommandId::Move,
    CommandId::Delete,
];
const MAX_INPUTS: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ArrayKind {
    Linear {
        offset: [f64; 3],
    },
    /// Each copy is rotated `angle_degrees` further about the axis through `center`.
    Polar {
        center: [f64; 3],
        axis: [f64; 3],
        angle_degrees: f64,
    },
}

fn vec3(v: &Value, nonzero: bool) -> Result<[f64; 3], &'static str> {
    let a = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or("invalid_arguments")?;
    let mut out = [0.0; 3];
    for (o, x) in out.iter_mut().zip(a) {
        *o = x
            .as_f64()
            .filter(|x| x.is_finite() && x.abs() <= 1e6)
            .ok_or("invalid_arguments")?;
    }
    if nonzero && out.iter().map(|x| x * x).sum::<f64>().sqrt() < 1e-12 {
        return Err("invalid_arguments");
    }
    Ok(out)
}

fn one_uuid(v: &Value) -> Result<Id, &'static str> {
    v.as_str()
        .filter(|s| is_uuid(s))
        .and_then(Id::parse_uuid)
        .filter(|id| *id != Id::NIL)
        .ok_or("invalid_arguments")
}

fn opt_bool(v: Option<&Value>) -> Result<Option<bool>, &'static str> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        _ => Err("invalid_arguments"),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Ext {
    Undo,
    Redo,
    /// #1258: return to the document state a `narwhal.history` step ID names.
    UndoTo(u64),
    /// #1039: null/absent preserves.
    UpdateLayer {
        layer: Id,
        name: Option<String>,
        color: Option<[u8; 3]>,
        visible: Option<bool>,
        locked: Option<bool>,
        make_current: bool,
    },
    /// #1041: reflect across the plane through `origin` with `normal`.
    Mirror {
        source: Id,
        origin: [f64; 3],
        normal: [f64; 3],
    },
    /// #1041: `count` total instances (the source + count-1 new copies).
    Array {
        source: Id,
        count: usize,
        kind: ArrayKind,
    },
    /// #1051 ops this host cannot perform exactly yet: refused by name before review.
    Unavailable(&'static str),
    Delete(Vec<Id>),
    Ungroup(Vec<Id>),
    Command {
        id: CommandId,
        name: String,
        options: Vec<(String, String)>,
        points: Vec<[f64; 3]>,
        objects: Vec<Id>,
    },
}

pub(crate) struct ExtBatch {
    request_id: String,
    label: String,
    step_id: String,
    step_name: String,
    ext: Ext,
}

#[derive(Default)]
pub(crate) struct Records {
    items: BTreeMap<String, Option<Value>>,
    /// (document revision after our commit, undo depth) of the latest record WE published.
    last_publish: Option<(u64, usize)>,
    /// The document revision right after OUR undo (redo is allowed only from there).
    last_undo: Option<u64>,
    /// The history step IDs of every record THIS session published (`undo_to` crosses no
    /// other). IDs are never reused within a document, and a new document revokes the session.
    own: BTreeSet<u64>,
}

impl Records {
    pub(crate) fn lookup(&self, id: &str) -> Option<Value> {
        self.items.get(id).map(|r| match r {
            None => json!({"status":"pending","request_id":id}),
            Some(result) => json!({"status":"finished","result":result}),
        })
    }
    pub(crate) fn cancel(&mut self, id: &str) -> Option<Value> {
        let entry = self.items.get_mut(id)?;
        if entry.is_some() {
            return Some(json!({"status":"too_late","request_id":id}));
        }
        *entry = Some(
            json!({"call_id":id,"is_error":true,"output":{"code":"modeling_cancelled","applied":false,"retry_safe":false}}),
        );
        Some(json!({"status":"cancelled","request_id":id}))
    }
    fn finish(&mut self, id: &str, output: Value, is_error: bool) -> Value {
        let result = json!({"call_id":id,"is_error":is_error,"output":output});
        self.items.insert(id.into(), Some(result.clone()));
        result
    }
}

fn request_id(args: &Map<String, Value>) -> Result<String, &'static str> {
    let id = args
        .get("request_id")
        .and_then(Value::as_str)
        .ok_or("invalid_arguments")?;
    if id.is_empty()
        || id.len() > 96
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return Err("invalid_arguments");
    }
    Ok(id.into())
}

fn uuids(v: &Value, min: usize) -> Result<Vec<Id>, &'static str> {
    let list = v.as_array().ok_or("invalid_arguments")?;
    if list.len() < min || list.len() > 64 {
        return Err("invalid_arguments");
    }
    let mut out: Vec<Id> = Vec::new();
    for s in list {
        let id = s
            .as_str()
            .filter(|s| is_uuid(s))
            .and_then(Id::parse_uuid)
            .ok_or("invalid_arguments")?;
        if id == Id::NIL || out.contains(&id) {
            return Err("invalid_arguments");
        }
        out.push(id);
    }
    Ok(out)
}

/// `Some` when the batch is an extension batch (validated here); `None` hands it to the
/// Blender-path validator unchanged.
pub(crate) fn parse(args: &Map<String, Value>) -> Result<Option<ExtBatch>, &'static str> {
    let op = args
        .get("batch")
        .and_then(|b| b["steps"].as_array())
        .map(|steps| {
            steps
                .iter()
                .filter_map(|s| s["action"]["op"].as_str())
                .find(|op| {
                    matches!(
                        *op,
                        "undo"
                            | "undo_to"
                            | "redo"
                            | "delete"
                            | "ungroup"
                            | "command"
                            | "update_layer"
                            | "mirror"
                            | "array"
                            | "offset_curve"
                            | "split_curve"
                            | "trim_curve"
                    )
                })
        });
    let Some(Some(op)) = op else { return Ok(None) };
    let request_id = request_id(args)?;
    if args.len() != 2 && !(args.len() == 3 && args.get("constraints").is_some_and(Value::is_null))
    {
        return Err("invalid_arguments");
    }
    let batch = args["batch"].as_object().ok_or("invalid_arguments")?;
    let label = batch
        .get("label")
        .and_then(Value::as_str)
        .ok_or("invalid_arguments")?;
    if batch.len() != 2
        || label.trim().is_empty()
        || label.len() > 128
        || label.chars().any(char::is_control)
    {
        return Err("invalid_arguments");
    }
    let steps = batch["steps"].as_array().ok_or("invalid_arguments")?;
    // Like Undo/CreateLayer: the op must be the batch's only step.
    let [step] = steps.as_slice() else {
        return Err("invalid_arguments");
    };
    let step = step.as_object().ok_or("invalid_arguments")?;
    let keys = ["id", "name", "publish", "replace", "action"];
    if step.len() != 5 || keys.iter().any(|k| !step.contains_key(*k)) {
        return Err("invalid_arguments");
    }
    let step_id = step["id"]
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 48
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        })
        .ok_or("invalid_arguments")?;
    let name = step["name"].as_str().ok_or("invalid_arguments")?;
    if name.trim().is_empty()
        || name.len() > 96
        || name.chars().any(char::is_control)
        || !step["replace"].is_null()
    {
        return Err("invalid_arguments");
    }
    let publish = step["publish"].as_bool().ok_or("invalid_arguments")?;
    let action = step["action"].as_object().ok_or("invalid_arguments")?;
    let only = |allowed: &[&str]| action.keys().all(|k| allowed.contains(&k.as_str()));
    let ext = match op {
        "update_layer"
            if !publish
                && only(&[
                    "op",
                    "layer_id",
                    "name",
                    "color",
                    "visible",
                    "locked",
                    "make_current",
                ]) =>
        {
            let layer = one_uuid(action.get("layer_id").ok_or("invalid_arguments")?)?;
            let name = match action.get("name") {
                None | Some(Value::Null) => None,
                Some(Value::String(n))
                    if !n.trim().is_empty()
                        && n.len() <= 255
                        && !n.chars().any(char::is_control) =>
                {
                    Some(n.clone())
                }
                _ => return Err("invalid_arguments"),
            };
            let color = match action.get("color") {
                None | Some(Value::Null) => None,
                Some(c) => Some(
                    serde_json::from_value::<[u8; 3]>(c.clone())
                        .map_err(|_| "invalid_arguments")?,
                ),
            };
            let (visible, locked) = (
                opt_bool(action.get("visible"))?,
                opt_bool(action.get("locked"))?,
            );
            let make_current = opt_bool(action.get("make_current"))?.unwrap_or(false);
            if name.is_none()
                && color.is_none()
                && visible.is_none()
                && locked.is_none()
                && !make_current
            {
                return Err("invalid_arguments");
            }
            Ext::UpdateLayer {
                layer,
                name,
                color,
                visible,
                locked,
                make_current,
            }
        }
        "mirror" if publish && action.len() == 4 && only(&["op", "source", "origin", "normal"]) => {
            Ext::Mirror {
                source: one_uuid(&action["source"])?,
                origin: vec3(&action["origin"], false)?,
                normal: vec3(&action["normal"], true)?,
            }
        }
        "array"
            if publish
                && only(&[
                    "op",
                    "source",
                    "kind",
                    "count",
                    "offset",
                    "center",
                    "axis",
                    "angle_degrees",
                ]) =>
        {
            let count = action
                .get("count")
                .and_then(Value::as_u64)
                .filter(|c| (2..=64).contains(c))
                .ok_or("invalid_arguments")? as usize;
            let kind = match action.get("kind").and_then(Value::as_str) {
                Some("linear") if action.len() == 5 => ArrayKind::Linear {
                    offset: vec3(action.get("offset").ok_or("invalid_arguments")?, true)?,
                },
                Some("polar") if action.len() == 7 => ArrayKind::Polar {
                    center: vec3(action.get("center").ok_or("invalid_arguments")?, false)?,
                    axis: vec3(action.get("axis").ok_or("invalid_arguments")?, true)?,
                    angle_degrees: action
                        .get("angle_degrees")
                        .and_then(Value::as_f64)
                        .filter(|a| a.is_finite() && *a != 0.0 && a.abs() <= 360.0)
                        .ok_or("invalid_arguments")?,
                },
                _ => return Err("invalid_arguments"),
            };
            Ext::Array {
                source: one_uuid(&action["source"])?,
                count,
                kind,
            }
        }
        // MEASURED: command_core at this base has no Offset/Split/Trim session (ids 33-36
        // reserved upstream), and host_document has no exact curve offset/intersection.
        "offset_curve" | "split_curve" | "trim_curve" => {
            Ext::Unavailable("native_curve_edit_unavailable")
        }
        "undo_to" if publish && action.len() == 2 && only(&["op", "step_id"]) => {
            let id = action["step_id"]
                .as_u64()
                .filter(|_| action["step_id"].is_u64())
                .ok_or("invalid_arguments")?;
            Ext::UndoTo(id)
        }
        "undo" | "redo" if publish && action.len() == 1 => {
            if op == "undo" {
                Ext::Undo
            } else {
                Ext::Redo
            }
        }
        "delete" if !publish && action.len() == 2 && only(&["op", "sources"]) => {
            Ext::Delete(uuids(&action["sources"], 1)?)
        }
        "ungroup" if !publish && action.len() == 2 && only(&["op", "sources"]) => {
            Ext::Ungroup(uuids(&action["sources"], 1)?)
        }
        "command"
            if publish
                && only(&["op", "name", "options", "points", "objects"])
                && action.len() == 5 =>
        {
            let name = action["name"].as_str().ok_or("invalid_arguments")?;
            let catalog = Catalog::build(&native_facts());
            let id = match catalog.resolve(name).map(|e| &e.executor) {
                Some(Executor::Native(id)) if COMMAND_ALLOWLIST.contains(id) => *id,
                _ => return Err("invalid_arguments"),
            };
            let entry_name = catalog
                .resolve(name)
                .map(|e| e.name.clone())
                .unwrap_or_default();
            let options = action["options"].as_object().ok_or("invalid_arguments")?;
            if options.len() > 16 {
                return Err("invalid_arguments");
            }
            let mut opts = Vec::new();
            for (k, v) in options {
                if k.is_empty() || k.len() > 64 || !k.bytes().all(|c| c.is_ascii_alphanumeric()) {
                    return Err("invalid_arguments");
                }
                let text = match v {
                    Value::Bool(b) => {
                        if *b {
                            "Yes".to_string()
                        } else {
                            "No".to_string()
                        }
                    }
                    Value::Number(n) if n.as_f64().is_some_and(f64::is_finite) => n.to_string(),
                    Value::String(s)
                        if !s.is_empty()
                            && s.len() <= 64
                            && s.bytes().all(|c| c.is_ascii_alphanumeric()) =>
                    {
                        s.clone()
                    }
                    _ => return Err("invalid_arguments"),
                };
                opts.push((k.clone(), text));
            }
            let points = action["points"].as_array().ok_or("invalid_arguments")?;
            if points.len() > MAX_INPUTS {
                return Err("invalid_arguments");
            }
            let points = points
                .iter()
                .map(|p| {
                    let a = p
                        .as_array()
                        .filter(|a| a.len() == 3)
                        .ok_or("invalid_arguments")?;
                    let mut out = [0.0; 3];
                    for (o, v) in out.iter_mut().zip(a) {
                        *o = v
                            .as_f64()
                            .filter(|x| x.is_finite() && x.abs() <= 1e6)
                            .ok_or("invalid_arguments")?;
                    }
                    Ok(out)
                })
                .collect::<Result<Vec<_>, &'static str>>()?;
            let objects = if action["objects"].as_array().is_some_and(Vec::is_empty) {
                Vec::new()
            } else {
                uuids(&action["objects"], 1)?
            };
            Ext::Command {
                id,
                name: entry_name,
                options: opts,
                points,
                objects,
            }
        }
        _ => return Err("invalid_arguments"),
    };
    Ok(Some(ExtBatch {
        request_id,
        label: label.into(),
        step_id: step_id.into(),
        step_name: name.into(),
        ext,
    }))
}

impl HostAutomation {
    pub(crate) fn stage_extension(
        &mut self,
        doc: &Document,
        facts: &HostFacts,
        b: ExtBatch,
    ) -> Result<Value, &'static str> {
        if self.busy() {
            let advice = self.advice(Some(&b.request_id), "busy", None, false);
            return Ok(json!({"status":"busy","applied":false,"recovery_advice":advice}));
        }
        if self.used_ids.contains(&b.request_id) || self.ext.items.contains_key(&b.request_id) {
            return Ok(refused(self, &b.request_id, "modeling_call_replayed"));
        }
        // Refusals known before review (nothing reaches the card).
        let early = match &b.ext {
            Ext::Undo => self.undo_allowed(doc).err(),
            Ext::Redo => self.redo_allowed(doc).err(),
            Ext::UndoTo(id) => self.undo_to_target(doc, *id).err(),
            Ext::Delete(ids) => ids.iter().find_map(|id| deletable(doc, *id).err()),
            Ext::Ungroup(ids) => ids.iter().find_map(|id| ungroupable(doc, *id).err()),
            Ext::Command { objects, .. } => objects
                .iter()
                .find_map(|id| doc.object(*id).is_none().then_some("object_not_found")),
            Ext::UpdateLayer {
                layer,
                visible,
                locked,
                name,
                ..
            } => layer_edit_refusal(doc, facts, *layer, *visible, *locked, name.as_deref()),
            Ext::Mirror { source, .. } | Ext::Array { source, .. } => {
                doc.object(*source).is_none().then_some("object_not_found")
            }
            Ext::Unavailable(code) => Some(*code),
        };
        if facts.active_command.is_some() {
            return Ok(refused(self, &b.request_id, "modeling_context_unavailable"));
        }
        if let Some(code) = early {
            return Ok(refused(self, &b.request_id, code));
        }
        self.used_ids.insert(b.request_id.clone());
        self.ext.items.insert(b.request_id.clone(), None);
        let summary = match &b.ext {
            Ext::Undo => json!({"op":"undo","record":doc.undo_name()}),
            Ext::Redo => json!({"op":"redo","record":doc.redo_name()}),
            Ext::UndoTo(id) => {
                let (steps, forward) = self.undo_to_target(doc, *id)?;
                json!({"op":"undo_to","step_id":id,"direction":if forward {"redo"} else {"undo"},
                    "records":steps})
            }
            // #1037: the card lists every object that will be deleted.
            Ext::Delete(ids) => json!({"op":"delete","objects":ids.iter().map(|id| json!({
                "object_id":id.to_uuid_string(),"name":doc.object(*id).map(|o| o.attributes.name.clone())})).collect::<Vec<_>>()}),
            // the card lists every object and the groups it leaves
            Ext::Ungroup(ids) => json!({"op":"ungroup","objects":ids.iter().map(|id| {
                let o = doc.object(*id);
                json!({"object_id":id.to_uuid_string(),"name":o.map(|o| o.attributes.name.clone()),
                    "groups":o.map(|o| o.attributes.groups.iter().map(|g| json!({"group_id":g.to_uuid_string(),
                        "name":doc.group(*g).map(|g| g.name.clone())})).collect::<Vec<_>>())})}).collect::<Vec<_>>()}),
            Ext::Command {
                name,
                options,
                points,
                objects,
                ..
            } => json!({"op":"command","name":name,
                "options":options.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),"points":points,
                "objects":objects.iter().map(Id::to_uuid_string).collect::<Vec<_>>()}),
            Ext::UpdateLayer {
                layer,
                name,
                color,
                visible,
                locked,
                make_current,
            } => json!({"op":"update_layer",
                "layer_id":layer.to_uuid_string(),"name":name,"color":color,"visible":visible,"locked":locked,
                "make_current":make_current}),
            Ext::Mirror {
                source,
                origin,
                normal,
            } => json!({"op":"mirror","source":source.to_uuid_string(),
                "origin":origin,"normal":normal}),
            Ext::Array {
                source,
                count,
                kind,
            } => json!({"op":"array","source":source.to_uuid_string(),
                "count":count,"kind":format!("{kind:?}")}),
            Ext::Unavailable(_) => return Err("read_failed"),
        };
        let fingerprint = crate::fingerprint(&self.session_id(), doc);
        self.pending = Some(Staged {
            review: Review {
                request_id: b.request_id.clone(),
                kind: ReviewKind::Extension,
                label: b.label.clone(),
                summary,
            },
            ticket: None,
            batch: json!({"label":b.label,"step":b.step_id,"fingerprint":fingerprint,"ext":ext_json(&b.ext),
                "name":b.step_name,"request_id":b.request_id}),
            ext: Some(b.ext.clone()),
        });
        Ok(
            json!({"status":"awaiting_local_review","request_id":b.request_id,"applied":false,"poll_tool":"narwhal.model_result"}),
        )
    }

    fn undo_allowed(&self, doc: &Document) -> Result<(), &'static str> {
        match self.ext.last_publish {
            Some((rev, depth))
                if rev == doc.revision() && depth == doc.undo_count() && doc.can_undo() =>
            {
                Ok(())
            }
            _ => Err("undo_requires_explicit_request_and_latest_ai_record"),
        }
    }
    fn redo_allowed(&self, doc: &Document) -> Result<(), &'static str> {
        if !doc.can_redo() {
            return Err("redo_stack_empty");
        }
        match self.ext.last_undo {
            Some(rev) if rev == doc.revision() => Ok(()),
            _ => Err("redo_requires_latest_ai_undo"),
        }
    }
    fn undo_to_target(&self, doc: &Document, id: u64) -> Result<(Vec<String>, bool), &'static str> {
        let (undo, redo) = doc.history_steps();
        history_target(&undo, &redo, &self.ext.own, id)
    }
    /// Remember a record this session published (any path), for undo eligibility. `before` is
    /// the document's edit state before the publication: when it is unchanged nothing was
    /// recorded, and the latest record is not this session's to claim.
    pub(crate) fn note_published(&mut self, doc: &Document, before: u64) {
        if doc.edit_state() == before {
            return;
        }
        self.ext.own.insert(doc.edit_state());
        self.ext.last_publish = Some((doc.revision(), doc.undo_count()));
        self.ext.last_undo = None;
    }
}

/// The records between the current position and the history step `id`, and whether they are
/// Redo records. `undo` is oldest first, `redo` in the order Redo applies them. A step that is
/// not in the history any more is `stale_step_id`; the current step is `step_already_current`;
/// a record in between that is not in `own` refuses the whole move.
fn history_target(
    undo: &[(u64, &str)],
    redo: &[(u64, &str)],
    own: &BTreeSet<u64>,
    id: u64,
) -> Result<(Vec<String>, bool), &'static str> {
    let (crossed, forward): (Vec<_>, bool) =
        if let Some(i) = undo.iter().position(|(s, _)| *s == id) {
            (undo[i + 1..].iter().rev().collect(), false)
        } else if let Some(i) = redo.iter().position(|(s, _)| *s == id) {
            (redo[..=i].iter().collect(), true)
        } else {
            return Err("stale_step_id");
        };
    if crossed.is_empty() {
        return Err("step_already_current");
    }
    if crossed.iter().any(|(s, _)| !own.contains(s)) {
        return Err("step_crosses_record_not_made_by_this_session");
    }
    Ok((
        crossed.iter().map(|(_, n)| (*n).to_string()).collect(),
        forward,
    ))
}

/// One step through a history.
trait Steps {
    fn step(&mut self, forward: bool) -> Result<(), &'static str>;
}
impl Steps for Document {
    fn step(&mut self, forward: bool) -> Result<(), &'static str> {
        if forward {
            self.redo().map(drop).map_err(|_| "redo_failed")
        } else {
            self.undo().map(drop).map_err(|_| "undo_failed")
        }
    }
}

/// A walk that stopped partway: why, and how many steps are still applied after the steps
/// taken were reversed (0: the document is back where it started).
#[derive(Debug, PartialEq)]
struct WalkFailure {
    code: &'static str,
    steps_applied: usize,
}

fn walk(history: &mut impl Steps, count: usize, forward: bool) -> Result<(), WalkFailure> {
    for taken in 0..count {
        if let Err(code) = history.step(forward) {
            let reversed = (0..taken)
                .take_while(|_| history.step(!forward).is_ok())
                .count();
            return Err(WalkFailure {
                code,
                steps_applied: taken - reversed,
            });
        }
    }
    Ok(())
}

fn refused(auto: &HostAutomation, request_id: &str, code: &str) -> Value {
    let advice = auto.advice(Some(request_id), "refused", Some(code), true);
    json!({"status":"refused","applied":false,"code":code,"recovery_advice":advice})
}

fn ext_json(e: &Ext) -> Value {
    match e {
        Ext::Undo => json!("undo"),
        Ext::Redo => json!("redo"),
        Ext::UndoTo(id) => json!({"undo_to": id}),
        Ext::Delete(ids) => {
            json!({"delete": ids.iter().map(Id::to_uuid_string).collect::<Vec<_>>()})
        }
        Ext::Ungroup(ids) => {
            json!({"ungroup": ids.iter().map(Id::to_uuid_string).collect::<Vec<_>>()})
        }
        Ext::Command { name, .. } => json!({"command": name}),
        Ext::UpdateLayer { .. } => json!("update_layer"),
        Ext::Mirror { .. } => json!("mirror"),
        Ext::Array { .. } => json!("array"),
        Ext::Unavailable(code) => json!(code),
    }
}

/// Locked (object mode 2) or on an effectively locked layer: refused by name.
fn deletable(doc: &Document, id: Id) -> Result<(), &'static str> {
    let o = doc.object(id).ok_or("object_not_found")?;
    if o.attributes.mode == 2 {
        return Err("object_locked");
    }
    let mut at = o.attributes.layer;
    for _ in 0..256 {
        let Some(l) = doc.layer(at) else {
            return Ok(());
        };
        if l.locked {
            return Err("object_locked");
        }
        at = l.parent;
    }
    Err("object_locked")
}

pub(crate) fn decide(
    auto: &mut HostAutomation,
    doc: &mut Document,
    facts: &HostFacts,
    staged: Staged,
    allow: bool,
) -> Result<Value, &'static str> {
    let id = staged.review.request_id.clone();
    if !auto.ext.items.get(&id).is_some_and(Option::is_none) {
        return Err("modeling_decision_spent");
    }
    if !allow {
        auto.ext.finish(
            &id,
            json!({"code":"modeling_rejected","applied":false,"retry_safe":false}),
            true,
        );
        return Ok(json!({"status":"modeling_rejected"}));
    }
    // Stale: the document changed between the request and the decision.
    if staged.batch["fingerprint"] != json!(crate::fingerprint(&auto.session_id(), doc)) {
        let r = auto.ext.finish(
            &id,
            json!({"code":"modeling_context_stale","applied":false,"retry_safe":false}),
            true,
        );
        return Ok(json!({"status":"modeling_recorded","result":r}));
    }
    let label = staged.batch["label"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let ext = staged.ext.clone().ok_or("nothing_pending")?;
    let component = staged.batch["name"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let token = staged.batch["request_id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let before = doc.revision();
    let state = doc.edit_state();
    let mut walk_failure = None;
    let outcome: Result<Value, &'static str> = match ext {
        Ext::Undo => auto.undo_allowed(doc).and_then(|_| doc.undo().map_err(|_| "undo_failed")).map(|name| {
            auto.ext.last_publish = None;
            auto.ext.last_undo = Some(doc.revision());
            json!({"applied":true,"objects":[],"undo_performed":true,"label":format!("Undo {name}")})
        }),
        Ext::Redo => auto.redo_allowed(doc).and_then(|_| doc.redo().map_err(|_| "redo_failed")).map(|name| {
            auto.note_published(doc, state);
            json!({"applied":true,"objects":[],"redo_performed":true,"label":format!("Redo {name}")})
        }),
        Ext::UndoTo(id) => auto.undo_to_target(doc, id).and_then(|(names, forward)| {
            walk(doc, names.len(), forward).map_err(|f| {
                let code = f.code;
                walk_failure = Some(f);
                code
            })?;
            if forward {
                auto.note_published(doc, state);
            } else {
                auto.ext.last_publish = None;
                auto.ext.last_undo = Some(doc.revision());
            }
            Ok(json!({"applied":true,"objects":[],"step_id":id,"direction":if forward {"redo"} else {"undo"},
                "undo_performed":!forward,"redo_performed":forward,"records":names,"label":format!("Return to step {id}")}))
        }),
        Ext::Delete(ids) => delete(doc, &ids, &label).inspect(|_| auto.note_published(doc, state)),
        Ext::Ungroup(ids) => ungroup(doc, &ids, &label).inspect(|_| auto.note_published(doc, state)),
        Ext::Command { id, name, options, points, objects } => {
            run_command(auto, doc, facts, id, &name, &options, &points, &objects, &label)
                .inspect(|_| auto.note_published(doc, state))
        }
        Ext::UpdateLayer { layer, name, color, visible, locked, make_current } => {
            update_layer(auto, doc, facts, layer, name, color, visible, locked, make_current, &label)
        }
        Ext::Mirror { source, origin, normal } => {
            copies(doc, source, &[mirror_matrix(origin, normal)], &label, &component, &token)
                .inspect(|_| auto.note_published(doc, state))
        }
        Ext::Array { source, count, kind } => {
            let ms: Vec<[f64; 16]> = (1..count).map(|i| array_matrix(&kind, i as f64)).collect();
            copies(doc, source, &ms, &label, &component, &token).inspect(|_| auto.note_published(doc, state))
        }
        Ext::Unavailable(code) => Err(code),
    };
    let result = match outcome {
        Ok(mut out) => {
            out["revision_before"] = json!(before);
            out["revision_after"] = json!(doc.revision());
            auto.ext.finish(&id, out, false)
        }
        Err(code) => {
            let mut out = json!({"code":code,"applied":false,"retry_safe":false,
                "failed_step":staged.batch["step"]});
            if let Some(f) = walk_failure {
                out["applied"] = json!(f.steps_applied > 0);
                out["steps_applied"] = json!(f.steps_applied);
                out["rollback_confirmed"] = json!(f.steps_applied == 0);
            }
            auto.ext.finish(&id, out, true)
        }
    };
    Ok(json!({"status":"modeling_recorded","result":result}))
}

/// Ungroup refuses what Delete refuses (locked) and objects in no group.
fn ungroupable(doc: &Document, id: Id) -> Result<(), &'static str> {
    deletable(doc, id)?;
    if doc
        .object(id)
        .is_some_and(|o| o.attributes.groups.is_empty())
    {
        return Err("object_not_grouped");
    }
    Ok(())
}

fn ungroup(doc: &mut Document, ids: &[Id], label: &str) -> Result<Value, &'static str> {
    for id in ids {
        ungroupable(doc, *id)?;
    }
    let mut tx = doc.begin(&format!("AI {label}"));
    let mut left = Vec::new();
    for id in ids {
        let mut o = tx.document().object(*id).ok_or("object_not_found")?.clone();
        left.push(json!({"object_id":id.to_uuid_string(),
            "left_groups":o.attributes.groups.iter().map(Id::to_uuid_string).collect::<Vec<_>>()}));
        o.attributes.groups.clear();
        tx.replace_object(o)
            .map_err(|_| "modeling_publication_failed")?;
    }
    tx.commit();
    Ok(json!({"applied":true,"objects":[],"ungrouped":left,"undo":format!("AI {label}")}))
}

fn delete(doc: &mut Document, ids: &[Id], label: &str) -> Result<Value, &'static str> {
    for id in ids {
        deletable(doc, *id)?;
    }
    let mut tx = doc.begin(&format!("AI {label}"));
    for id in ids {
        tx.delete_object(*id).map_err(|_| "object_not_found")?;
    }
    tx.commit();
    Ok(
        json!({"applied":true,"objects":[],"deleted":ids.iter().map(Id::to_uuid_string).collect::<Vec<_>>(),
        "undo":format!("AI {label}")}),
    )
}

#[allow(clippy::too_many_arguments)]
fn run_command(
    auto: &mut HostAutomation,
    doc: &mut Document,
    facts: &HostFacts,
    id: CommandId,
    name: &str,
    options: &[(String, String)],
    points: &[[f64; 3]],
    objects: &[Id],
    label: &str,
) -> Result<Value, &'static str> {
    let layer = facts
        .current_layer
        .filter(|l| doc.layer(*l).is_some())
        .ok_or("modeling_context_unavailable")?;
    let selection: Vec<String> = objects.iter().map(Id::to_uuid_string).collect();
    let ctx = CmdContext {
        cplane: CPlane::WORLD_TOP,
        model_unit: crate::reads::unit_name(doc.units().0),
        selection: &selection,
    };
    // Inputs in order: each option as its name then its value (as typed on the command
    // line), then the points, then one Enter to accept the remaining defaults.
    let mut inputs: Vec<Owned> = Vec::new();
    for (k, v) in options {
        inputs.push(Owned::Text(k.clone()));
        inputs.push(Owned::Text(v.clone()));
    }
    inputs.extend(points.iter().map(|p| Owned::Point(*p)));
    let mut revision = 1u64;
    let (mut session, mut reply) = Session::new(id, revision, &ctx);
    let mut request = 0u64;
    let mut queue = inputs.into_iter();
    let mut enter_sent = false;
    let undo_name = format!("AI {label}");
    let mut tx = doc.begin(&undo_name);
    let mut created = Vec::new();
    let mut moved = 0usize;
    let mut deleted = 0usize;
    loop {
        match reply.transition {
            Transition::Done => break,
            Transition::Cancelled | Transition::Failed => return Err("command_cancelled"),
            Transition::Effect => {
                let effect = reply.effect.clone().ok_or("command_effect_missing")?;
                let applied = apply_effect(auto, &mut tx, &effect.payload, layer, name);
                let (s, r) = match applied {
                    Ok(Applied {
                        text,
                        created: c,
                        moved: m,
                        deleted: d,
                    }) => {
                        let changed = !c.is_empty() || m > 0 || d > 0;
                        created.extend(c);
                        moved += m;
                        deleted += d;
                        if changed {
                            revision += 1;
                        }
                        session.resolve(
                            effect.request,
                            effect.id,
                            CmdOutcome::Applied {
                                revision,
                                text: &text,
                            },
                        )
                    }
                    Err(code) => {
                        let _ = session.resolve(
                            effect.request,
                            effect.id,
                            CmdOutcome::Failed {
                                revision,
                                reason: code,
                            },
                        );
                        return Err(code); // tx dropped: nothing recorded
                    }
                }
                .map_err(|_| "command_protocol_error")?;
                session = s;
                reply = r;
            }
            Transition::Prompt | Transition::Continue => {
                request += 1;
                let next = queue.next();
                let input = match &next {
                    Some(Owned::Text(t)) => Input::Text(t),
                    Some(Owned::Point(p)) => Input::Point(*p),
                    None if !enter_sent => {
                        enter_sent = true;
                        Input::Enter
                    }
                    // OURS (#1044): a prompt typed input does not answer aborts, never waits.
                    None => return Err("command_input_incomplete"),
                };
                let (s, r) = session
                    .feed(request, revision, input, &ctx)
                    .map_err(|_| "command_input_rejected")?;
                session = s;
                reply = r;
            }
        }
    }
    if queue.next().is_some() {
        return Err("command_input_unused");
    }
    for id in &created {
        let o = tx
            .document()
            .object(*id)
            .ok_or("command_publication_failed")?
            .clone();
        let tagged = crate::exec::tag(tx.document(), &o, label, &format!("command:{label}"))?;
        tx.replace_object(tagged)
            .map_err(|_| "command_publication_failed")?;
    }
    let objects: Vec<Value> = created.iter().filter_map(|id| tx.document().object(*id)).map(|o| json!({
        "object_id":o.id.to_uuid_string(),"name":o.attributes.name,"type":crate::reads::storage_type(&o.geometry.class)})).collect();
    tx.commit();
    Ok(
        json!({"applied":true,"command":name,"objects":objects,"moved":moved,"deleted":deleted,"undo":undo_name}),
    )
}

enum Owned {
    Text(String),
    Point([f64; 3]),
}

struct Applied {
    text: String,
    created: Vec<Id>,
    moved: usize,
    deleted: usize,
}

fn names_to_ids(names: &[String]) -> Result<Vec<Id>, &'static str> {
    names
        .iter()
        .map(|n| Id::parse_uuid(n).ok_or("object_not_found"))
        .collect()
}

fn apply_effect(
    auto: &mut HostAutomation,
    tx: &mut narwhal_host_document::Transaction<'_>,
    payload: &Payload,
    layer: Id,
    label: &str,
) -> Result<Applied, &'static str> {
    let created =
        |tx: &mut narwhal_host_document::Transaction<'_>, bytes| -> Result<Applied, &'static str> {
            let mut o = tx
                .document()
                .new_object(bytes, layer)
                .map_err(|_| "command_publication_failed")?;
            o.attributes.name = label.to_string();
            let id = tx.add_object(o).map_err(|_| "command_publication_failed")?;
            Ok(Applied {
                text: label.to_string(),
                created: vec![id],
                moved: 0,
                deleted: 0,
            })
        };
    match payload {
        Payload::CreateLine(a, b) => created(tx, polyline(&[*a, *b])?),
        Payload::CreateCircle(c, r, [x, y], _) => created(tx, frame_circle(*c, *r, *x, *y)?),
        Payload::CreateRectangle(corners, None) => created(
            tx,
            polyline(&[corners[0], corners[1], corners[2], corners[3], corners[0]])?,
        ),
        Payload::CreateRectangle(_, Some(_)) => Err("native_rounded_rectangle_unavailable"),
        Payload::CreateBox(c1, c2, h, plane) => {
            // World-aligned only: the Solid contract is a world-axis box.
            if *plane != CPlane::WORLD_TOP {
                return Err("native_cplane_box_unavailable");
            }
            let (lo, hi) = (
                [c1[0].min(c2[0]), c1[1].min(c2[1])],
                [c1[0].max(c2[0]), c1[1].max(c2[1])],
            );
            let z0 = c1[2].min(c1[2] + h);
            let solid = Solid::Box {
                origin: [lo[0], lo[1], z0],
                size: [hi[0] - lo[0], hi[1] - lo[1], h.abs()],
            };
            let produced = auto.producer.solid(tx.document(), solid, layer)?;
            let mut o = produced.object;
            o.id = Id::new_random();
            o.attributes.layer = layer;
            o.attributes.name = label.to_string();
            let id = tx.add_object(o).map_err(|_| "command_publication_failed")?;
            Ok(Applied {
                text: label.to_string(),
                created: vec![id],
                moved: 0,
                deleted: 0,
            })
        }
        Payload::TranslateObjects(names, v) => {
            let ids = names_to_ids(names)?;
            let m = crate::exec::transform_matrix(*v, [1.0; 3], [0.0; 3], 0.0, [0.0, 0.0, 1.0]);
            for id in &ids {
                let moved = tx
                    .document()
                    .transformed_object(*id, &m)
                    .map_err(|_| "analytic_master_transform_unavailable")?;
                tx.replace_object(moved)
                    .map_err(|_| "command_publication_failed")?;
            }
            Ok(Applied {
                text: ids.len().to_string(),
                created: Vec::new(),
                moved: ids.len(),
                deleted: 0,
            })
        }
        Payload::DeleteObjects(names) => {
            let ids = names_to_ids(names)?;
            for id in &ids {
                deletable(tx.document(), *id)?;
                tx.delete_object(*id).map_err(|_| "object_not_found")?;
            }
            Ok(Applied {
                text: ids.len().to_string(),
                created: Vec::new(),
                moved: 0,
                deleted: ids.len(),
            })
        }
        _ => Err("native_command_effect_unavailable"),
    }
}

// ---- save (#1047) ------------------------------------------------------------------------

pub(crate) fn save_tool(
    auto: &mut HostAutomation,
    doc: &Document,
    tool: &str,
    args: &Map<String, Value>,
) -> Result<Value, &'static str> {
    if args.len() != 1 {
        return Err("invalid_arguments");
    }
    let id = request_id(args)?;
    if tool == "narwhal.save_result" {
        return auto.ext.lookup(&id).ok_or("object_not_found");
    }
    if auto.busy() {
        let advice = auto.advice(Some(&id), "busy", None, false);
        return Ok(json!({"status":"busy","saved":false,"recovery_advice":advice}));
    }
    if auto.used_ids.contains(&id) || auto.ext.items.contains_key(&id) {
        return Ok(json!({"status":"refused","saved":false,"code":"save_replayed"}));
    }
    let format = match doc
        .path()
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
    {
        None => {
            return Ok(
                json!({"status":"refused","saved":false,"code":"document_untitled",
            "guidance":"An untitled document needs Save As with a local file choice; not available to automation yet."}),
            );
        }
        Some(e) if e.eq_ignore_ascii_case("3dm") => "3dm",
        Some(e) if e.eq_ignore_ascii_case("narwhal") => "narwhal",
        Some(_) => {
            return Ok(json!({"status":"refused","saved":false,"code":"save_format_unsupported"}));
        }
    };
    auto.used_ids.insert(id.clone());
    auto.ext.items.insert(id.clone(), None);
    auto.pending = Some(Staged {
        review: Review {
            request_id: id.clone(),
            kind: ReviewKind::Save,
            label: "Save".into(),
            summary: json!({"op":"save","format":format,"modified":doc.is_modified()}),
        },
        ticket: None,
        batch: json!({"format":format}),
        ext: None,
    });
    Ok(
        json!({"status":"awaiting_local_confirmation","request_id":id,"saved":false,"poll_tool":"narwhal.save_result"}),
    )
}

pub(crate) fn decide_save(
    auto: &mut HostAutomation,
    doc: &mut Document,
    staged: Staged,
    allow: bool,
) -> Result<Value, &'static str> {
    let id = staged.review.request_id;
    if !allow {
        let r = auto
            .ext
            .finish(&id, json!({"code":"save_declined","saved":false}), true);
        return Ok(json!({"status":"save_declined","result":r}));
    }
    let path = doc
        .path()
        .map(std::path::Path::to_path_buf)
        .ok_or("document_untitled")?;
    let saved = match staged.batch["format"].as_str() {
        Some("3dm") => doc.save_3dm(&path),
        Some("narwhal") => doc.save_narwhal(&path),
        _ => return Err("save_format_unsupported"),
    };
    // No paths or native error text cross the channel.
    let r = match saved {
        Ok(()) => auto.ext.finish(
            &id,
            json!({"saved":true,"format":staged.batch["format"],"modified":doc.is_modified()}),
            false,
        ),
        Err(_) => auto
            .ext
            .finish(&id, json!({"code":"save_failed","saved":false}), true),
    };
    Ok(json!({"status":"save_recorded","result":r}))
}

/// The native host's catalog view: its document adapter is native, so native commands resolve
/// to `Executor::Native` (as narwhal_host's runner builds it).
fn native_facts() -> CatalogFacts {
    CatalogFacts {
        document_adapter: true,
        ..Default::default()
    }
}

// ---- layer edits (#1039) ------------------------------------------------------------------

/// Refusals for an update_layer request (also re-checked at execution).
fn layer_edit_refusal(
    doc: &Document,
    facts: &HostFacts,
    layer: Id,
    visible: Option<bool>,
    locked: Option<bool>,
    name: Option<&str>,
) -> Option<&'static str> {
    let Some(l) = doc.layer(layer) else {
        return Some("layer_not_found");
    };
    // MEASURED (reference application): the current layer cannot be hidden or locked.
    if facts.current_layer == Some(layer) && (visible == Some(false) || locked == Some(true)) {
        return Some("current_layer_cannot_be_hidden_or_locked");
    }
    // Sibling uniqueness, as create_layer.
    if let Some(n) = name
        && doc
            .layers()
            .iter()
            .any(|o| o.id != l.id && o.parent == l.parent && o.name.eq_ignore_ascii_case(n))
    {
        return Some("layer_name_conflict");
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn update_layer(
    auto: &mut HostAutomation,
    doc: &mut Document,
    facts: &HostFacts,
    layer: Id,
    name: Option<String>,
    color: Option<[u8; 3]>,
    visible: Option<bool>,
    locked: Option<bool>,
    make_current: bool,
    label: &str,
) -> Result<Value, &'static str> {
    if let Some(code) = layer_edit_refusal(doc, facts, layer, visible, locked, name.as_deref()) {
        return Err(code);
    }
    let mut l = doc.layer(layer).ok_or("layer_not_found")?.clone();
    if make_current
        && (visible == Some(false)
            || locked == Some(true)
            || (visible.is_none() && !l.visible)
            || (locked.is_none() && l.locked))
    {
        return Err("current_layer_cannot_be_hidden_or_locked");
    }
    if let Some(n) = name {
        l.name = n;
    }
    if let Some(c) = color {
        l.color = [c[0], c[1], c[2], 255];
    }
    if let Some(v) = visible {
        l.visible = v;
    }
    if let Some(k) = locked {
        l.locked = k;
    }
    let row = json!({"layer_id":l.id.to_uuid_string(),"name":l.name,"color":l.color,"visible":l.visible,"locked":l.locked});
    let state = doc.edit_state();
    let mut tx = doc.begin(&format!("AI {label}"));
    tx.set_layer(l).map_err(|_| "layer_not_found")?;
    let recorded = tx.commit();
    if recorded {
        auto.note_published(doc, state);
    }
    // The current layer is host state (not document history): a queued host action.
    if make_current {
        auto.actions.push(crate::HostAction::SetCurrentLayer(layer));
    }
    Ok(
        json!({"applied":true,"objects":[],"layer":row,"current_layer_requested":make_current,"undo_recorded":recorded}),
    )
}

// ---- mirror / array (#1041) --------------------------------------------------------------

/// Reflection across the plane through `o` with normal `n`: p' = p - 2((p-o).n)n. Row-major.
pub(crate) fn mirror_matrix(o: [f64; 3], n: [f64; 3]) -> [f64; 16] {
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    let n = [n[0] / len, n[1] / len, n[2] / len];
    let d = o[0] * n[0] + o[1] * n[1] + o[2] * n[2];
    let mut m = [0.0; 16];
    for i in 0..3 {
        for j in 0..3 {
            m[i * 4 + j] = f64::from(u8::from(i == j)) - 2.0 * n[i] * n[j];
        }
        m[i * 4 + 3] = 2.0 * d * n[i];
    }
    m[15] = 1.0;
    m
}

pub(crate) fn array_matrix(kind: &ArrayKind, i: f64) -> [f64; 16] {
    match kind {
        ArrayKind::Linear { offset } => crate::exec::transform_matrix(
            [offset[0] * i, offset[1] * i, offset[2] * i],
            [1.0; 3],
            [0.0; 3],
            0.0,
            [0.0, 0.0, 1.0],
        ),
        ArrayKind::Polar {
            center,
            axis,
            angle_degrees,
        } => crate::exec::transform_matrix([0.0; 3], [1.0; 3], *center, angle_degrees * i, *axis),
    }
}

/// New exact copies of `source`, one per matrix, in ONE Undo record. Exact: openNURBS
/// transforms the geometry itself; an OCCT master is refused (only the kernel may move it).
fn copies(
    doc: &mut Document,
    source: Id,
    ms: &[[f64; 16]],
    label: &str,
    component: &str,
    token: &str,
) -> Result<Value, &'static str> {
    let mut made = Vec::new();
    for m in ms {
        let moved = doc
            .transformed_object(source, m)
            .map_err(|_| "analytic_master_transform_unavailable")?;
        let mut copy = doc
            .duplicate_object(source)
            .map_err(|_| "object_not_found")?;
        copy.geometry = moved.geometry;
        // A reflection reverses orientation: a closed brep is flipped back to outward faces.
        let mut copy = doc
            .object_oriented_outward(&copy)
            .map_err(|_| "modeling_publication_failed")?;
        copy.attributes.name = component.to_string();
        made.push(crate::exec::tag(doc, &copy, component, token)?);
    }
    let mut tx = doc.begin(&format!("AI {label}"));
    let mut rows = Vec::new();
    for o in made {
        let id = tx
            .add_object(o)
            .map_err(|_| "modeling_publication_failed")?;
        let bytes = tx
            .document()
            .geometry_archive(id)
            .map_err(|_| "modeling_publication_failed")?;
        let (b, faces, solid) = narwhal_host_document::geometry_facts(&bytes)
            .map_err(|_| "modeling_publication_failed")?;
        rows.push(
            json!({"object_id":id.to_uuid_string(),"bounds":[[b[0],b[1],b[2]],[b[3],b[4],b[5]]],
            "brep_faces":faces,"solid":solid}),
        );
    }
    tx.commit();
    Ok(json!({"applied":true,"objects":rows,"undo":format!("AI {label}")}))
}

#[cfg(test)]
mod tests {
    //! These need no openNURBS glue: `Document` steps through the same `Steps` trait.
    use super::*;

    /// A history position; `fails` lists the step calls (counted from 0) that are refused.
    struct Fake {
        at: i32,
        calls: usize,
        fails: Vec<usize>,
    }
    impl Steps for Fake {
        fn step(&mut self, forward: bool) -> Result<(), &'static str> {
            let call = self.calls;
            self.calls += 1;
            if self.fails.contains(&call) {
                return Err(if forward {
                    "redo_failed"
                } else {
                    "undo_failed"
                });
            }
            self.at += if forward { 1 } else { -1 };
            Ok(())
        }
    }
    fn fake(fails: &[usize]) -> Fake {
        Fake {
            at: 10,
            calls: 0,
            fails: fails.to_vec(),
        }
    }

    #[test]
    fn walk_steps_the_requested_way() {
        for (forward, end) in [(false, 7), (true, 13)] {
            let mut h = fake(&[]);
            assert_eq!(walk(&mut h, 3, forward), Ok(()));
            assert_eq!((h.at, h.calls), (end, 3));
        }
    }

    #[test]
    fn a_walk_that_fails_partway_is_reversed() {
        for (forward, code) in [(false, "undo_failed"), (true, "redo_failed")] {
            let mut h = fake(&[2]);
            let failure = walk(&mut h, 4, forward).unwrap_err();
            assert_eq!((failure.code, failure.steps_applied), (code, 0));
            assert_eq!(h.at, 10, "back at the start");
        }
    }

    #[test]
    fn a_walk_that_cannot_be_reversed_reports_the_steps_left_applied() {
        // Steps 0-2 succeed, 3 fails, one reversal succeeds, the next fails.
        let mut h = fake(&[3, 5]);
        let failure = walk(&mut h, 4, false).unwrap_err();
        assert_eq!((failure.code, failure.steps_applied), ("undo_failed", 2));
        assert_eq!(h.at, 8);
    }

    #[test]
    fn history_target_names_the_crossed_records_and_the_direction() {
        let undo = [(1, "a"), (2, "b"), (3, "c")];
        let redo = [(4, "d"), (5, "e")];
        let own = BTreeSet::from([2, 3, 4, 5]);
        let names = |v: &[&str]| v.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let target = |own: &BTreeSet<u64>, id| history_target(&undo, &redo, own, id);
        // Step 1 is not this session's; going back TO it crosses only 3 and 2.
        assert_eq!(target(&own, 1), Ok((names(&["c", "b"]), false)));
        assert_eq!(target(&own, 5), Ok((names(&["d", "e"]), true)));
        assert_eq!(target(&own, 3), Err("step_already_current"));
        assert_eq!(target(&own, 9), Err("stale_step_id"));
        let foreign = Err("step_crosses_record_not_made_by_this_session");
        for (missing, id) in [(2, 1), (3, 1), (4, 5), (5, 5)] {
            let mut own = own.clone();
            own.remove(&missing);
            assert_eq!(target(&own, id), foreign, "{missing}");
        }
    }

    #[test]
    fn a_publication_that_recorded_nothing_claims_no_record() {
        // Only this test needs a real document, and so the glue.
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let mut doc = Document::new().unwrap();
        let mut auto = HostAutomation::new("test", &"0".repeat(32), true).unwrap();
        let mut layer = doc.layers()[0].clone();
        layer.id = Id::new_random();
        layer.name = "User layer".into();
        let before = doc.edit_state();
        let mut tx = doc.begin("User layer");
        tx.add_layer(layer).unwrap();
        assert!(tx.commit());
        auto.note_published(&doc, doc.edit_state());
        assert!(auto.ext.own.is_empty());
        assert!(auto.undo_allowed(&doc).is_err());
        // The same record, seen as new since `before`, is claimed.
        auto.note_published(&doc, before);
        assert!(auto.ext.own.contains(&doc.edit_state()));
        assert!(auto.undo_allowed(&doc).is_ok());
    }
}
