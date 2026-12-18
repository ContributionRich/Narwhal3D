// SPDX-License-Identifier: GPL-3.0-or-later
//! EXTENSION ops the Blender path does not serve yet, to the specs in the AI/MCP issues:
//!
//! * `undo` / `redo` (#1038): single-step batch `{op:"undo"|"redo"}`, publish=true,
//!   replace=null (Undo's measured batch shape). Local approval is the explicit request;
//!   only the latest record THIS session published (undo) or undid (redo) may be stepped,
//!   and only while the document has not changed since. MEASURED difference: the Blender
//!   MCP path refuses every external undo (`undo_requires_explicit_request_and_latest_ai_record`,
//!   because only an in-app turn can set the Gate's undo intent).
//! * `delete` (#1037): `{op:"delete", sources:[uuid,...]}` 1-64 distinct non-nil UUIDs,
//!   publish=false, replace=null. Locked objects (object or effective layer) refused by name.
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
use std::collections::BTreeMap;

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
pub(crate) enum Ext {
    Undo,
    Redo,
    Delete(Vec<Id>),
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
    ext: Ext,
}

#[derive(Default)]
pub(crate) struct Records {
    items: BTreeMap<String, Option<Value>>,
    /// (document revision after our commit, undo depth) of the latest record WE published.
    last_publish: Option<(u64, usize)>,
    /// The document revision right after OUR undo (redo is allowed only from there).
    last_undo: Option<u64>,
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
                .find(|op| matches!(*op, "undo" | "redo" | "delete" | "command"))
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
            Ext::Delete(ids) => ids.iter().find_map(|id| deletable(doc, *id).err()),
            Ext::Command { objects, .. } => objects
                .iter()
                .find_map(|id| doc.object(*id).is_none().then_some("object_not_found")),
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
            // #1037: the card lists every object that will be deleted.
            Ext::Delete(ids) => json!({"op":"delete","objects":ids.iter().map(|id| json!({
                "object_id":id.to_uuid_string(),"name":doc.object(*id).map(|o| o.attributes.name.clone())})).collect::<Vec<_>>()}),
            Ext::Command {
                name,
                options,
                points,
                objects,
                ..
            } => json!({"op":"command","name":name,
                "options":options.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),"points":points,
                "objects":objects.iter().map(Id::to_uuid_string).collect::<Vec<_>>()}),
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
            batch: json!({"label":b.label,"step":b.step_id,"fingerprint":fingerprint,"ext":ext_json(&b.ext)}),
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
    /// Remember a record this session published (any path), for undo eligibility.
    pub(crate) fn note_published(&mut self, doc: &Document) {
        self.ext.last_publish = Some((doc.revision(), doc.undo_count()));
        self.ext.last_undo = None;
    }
}

fn refused(auto: &HostAutomation, request_id: &str, code: &str) -> Value {
    let advice = auto.advice(Some(request_id), "refused", Some(code), true);
    json!({"status":"refused","applied":false,"code":code,"recovery_advice":advice})
}

fn ext_json(e: &Ext) -> Value {
    match e {
        Ext::Undo => json!("undo"),
        Ext::Redo => json!("redo"),
        Ext::Delete(ids) => {
            json!({"delete": ids.iter().map(Id::to_uuid_string).collect::<Vec<_>>()})
        }
        Ext::Command { name, .. } => json!({"command": name}),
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
    let ext = reparse(&staged)?;
    let before = doc.revision();
    let outcome: Result<Value, &'static str> = match ext {
        Ext::Undo => auto.undo_allowed(doc).and_then(|_| doc.undo().map_err(|_| "undo_failed")).map(|name| {
            auto.ext.last_publish = None;
            auto.ext.last_undo = Some(doc.revision());
            json!({"applied":true,"objects":[],"undo_performed":true,"label":format!("Undo {name}")})
        }),
        Ext::Redo => auto.redo_allowed(doc).and_then(|_| doc.redo().map_err(|_| "redo_failed")).map(|name| {
            auto.note_published(doc);
            json!({"applied":true,"objects":[],"redo_performed":true,"label":format!("Redo {name}")})
        }),
        Ext::Delete(ids) => delete(doc, &ids, &label).inspect(|_| auto.note_published(doc)),
        Ext::Command { id, name, options, points, objects } => {
            run_command(auto, doc, facts, id, &name, &options, &points, &objects, &label)
                .inspect(|_| auto.note_published(doc))
        }
    };
    let result = match outcome {
        Ok(mut out) => {
            out["revision_before"] = json!(before);
            out["revision_after"] = json!(doc.revision());
            auto.ext.finish(&id, out, false)
        }
        Err(code) => auto.ext.finish(
            &id,
            json!({"code":code,"applied":false,"retry_safe":false,
            "failed_step":staged.batch["step"]}),
            true,
        ),
    };
    Ok(json!({"status":"modeling_recorded","result":result}))
}

fn reparse(staged: &Staged) -> Result<Ext, &'static str> {
    // The staged summary holds everything; rebuild the op from it (never from new input).
    let s = &staged.review.summary;
    Ok(match s["op"].as_str() {
        Some("undo") => Ext::Undo,
        Some("redo") => Ext::Redo,
        Some("delete") => Ext::Delete(
            s["objects"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|o| o["object_id"].as_str().and_then(Id::parse_uuid))
                .collect(),
        ),
        Some("command") => {
            let catalog = Catalog::build(&native_facts());
            let name = s["name"].as_str().unwrap_or_default().to_string();
            let Some(Executor::Native(id)) = catalog.resolve(&name).map(|e| e.executor.clone())
            else {
                return Err("command_not_allowed");
            };
            Ext::Command {
                id,
                name,
                options: s["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| Some((p[0].as_str()?.to_string(), p[1].as_str()?.to_string())))
                    .collect(),
                points: serde_json::from_value(s["points"].clone())
                    .map_err(|_| "invalid_arguments")?,
                objects: s["objects"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|o| o.as_str().and_then(Id::parse_uuid))
                    .collect(),
            }
        }
        _ => return Err("invalid_arguments"),
    })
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
            Transition::Prompt => {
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
