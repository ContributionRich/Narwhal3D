// SPDX-License-Identifier: GPL-3.0-or-later
//! The metadata reads (MEASURED: `narwhal3d/automation_tools.py` `ApplicationReader`), with
//! the same argument rules, bounds, pagination and result keys, against `host_document`.

use crate::{HostAutomation, HostFacts, ascii_json};
use narwhal_host_document::{
    ANALYTIC_MASTER, Document, Id, Object, REPRESENTATION_KEY, SubObjectKind,
};
use serde_json::{Map, Value, json};

pub const MAX_SCAN: u64 = 10_000;
pub const MAX_PAGE: u64 = 32;
pub const MAX_SELECTION: usize = 64;
pub const MAX_CONTEXT_BYTES: usize = 48 * 1024;
pub const MAX_NAME: usize = 256;

pub(crate) fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                *c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

/// MEASURED: `validate_arguments`.
#[allow(clippy::collapsible_match)]
pub(crate) fn validate_arguments(
    tool: &str,
    args: &Map<String, Value>,
) -> Result<(), &'static str> {
    if !crate::READ_TOOLS.contains(&tool) {
        return Err("tool_not_allowed");
    }
    let int = |v: &Value| v.as_u64().filter(|_| v.is_u64());
    match tool {
        "narwhal.capabilities" => {
            if args.keys().any(|k| k != "expected_version") {
                return Err("invalid_arguments");
            }
            if let Some(v) = args.get("expected_version")
                && int(v).is_none_or(|n| n < 1)
            {
                return Err("invalid_arguments");
            }
        }
        "narwhal.object_summary" => {
            if args.len() != 1
                || !args
                    .get("object_id")
                    .and_then(Value::as_str)
                    .is_some_and(is_uuid)
            {
                return Err("invalid_arguments");
            }
        }
        "narwhal.objects" | "narwhal.layers" | "narwhal.groups" => {
            let ok = args.len() == 2
                && args
                    .get("offset")
                    .and_then(int)
                    .is_some_and(|n| n <= MAX_SCAN)
                && args
                    .get("limit")
                    .and_then(int)
                    .is_some_and(|n| (1..=MAX_PAGE).contains(&n));
            if !ok {
                return Err("invalid_arguments");
            }
        }
        _ if !args.is_empty() => return Err("invalid_arguments"),
        _ => {}
    }
    Ok(())
}

/// DERIVED: openNURBS `ON::LengthUnitSystem` values (opennurbs_defines.h, rhino3dm 8.35)
/// named as rhino3dm's `UnitSystem` enum, which is what `model.unit_system()` reports.
pub fn unit_name(units: u32) -> &'static str {
    match units {
        0 => "None",
        1 => "Microns",
        2 => "Millimeters",
        3 => "Centimeters",
        4 => "Meters",
        5 => "Kilometers",
        6 => "Microinches",
        7 => "Mils",
        8 => "Inches",
        9 => "Feet",
        10 => "Miles",
        11 => "CustomUnits",
        12 => "Angstroms",
        13 => "Nanometers",
        14 => "Decimeters",
        15 => "Dekameters",
        16 => "Hectometers",
        17 => "Megameters",
        18 => "Gigameters",
        19 => "Yards",
        20 => "PrintersPoints",
        21 => "PrintersPicas",
        22 => "NauticalMiles",
        23 => "AstronomicalUnits",
        24 => "LightYears",
        25 => "Parsecs",
        _ => "Unset",
    }
}

/// Inverse of [`unit_name`] for the 24 fixed-scale openNURBS `ON::LengthUnitSystem` values.
/// Refuses placeholders (`None`/`Unset`), `CustomUnits`, and unknown unit names (`None`).
pub fn unit_code(name: &str) -> Option<u32> {
    match name {
        "Microns" => Some(1),
        "Millimeters" => Some(2),
        "Centimeters" => Some(3),
        "Meters" => Some(4),
        "Kilometers" => Some(5),
        "Microinches" => Some(6),
        "Mils" => Some(7),
        "Inches" => Some(8),
        "Feet" => Some(9),
        "Miles" => Some(10),
        "Angstroms" => Some(12),
        "Nanometers" => Some(13),
        "Decimeters" => Some(14),
        "Dekameters" => Some(15),
        "Hectometers" => Some(16),
        "Megameters" => Some(17),
        "Gigameters" => Some(18),
        "Yards" => Some(19),
        "PrinterPoints" | "PrintersPoints" => Some(20),
        "PrinterPicas" | "PrintersPicas" => Some(21),
        "NauticalMiles" => Some(22),
        "AstronomicalUnits" => Some(23),
        "LightYears" => Some(24),
        "Parsecs" => Some(25),
        _ => None,
    }
}

fn validated_extra_tolerances(doc: &Document) -> Result<(f64, f64), &'static str> {
    let angle_deg = doc.angle_tolerance_degrees();
    let rel = doc.relative_tolerance();
    if !angle_deg.is_finite() || angle_deg <= 0.0 || !rel.is_finite() || rel <= 0.0 {
        return Err("read_failed");
    }
    Ok((angle_deg, rel))
}

fn text(s: &str) -> String {
    s.chars().take(MAX_NAME).collect()
}

fn provenance(source: &str) -> Value {
    json!({"source":source,"consistency":"live_not_snapshot","geometry_measured":false})
}

fn unavailable(reason: &str) -> Value {
    json!({"available":false,"reason":reason})
}

fn size(v: &Value) -> usize {
    ascii_json(v).map_or(usize::MAX, |b| b.len())
}

pub(crate) fn layer_index(doc: &Document, layer: Id) -> i64 {
    doc.layers()
        .iter()
        .position(|l| l.id == layer)
        .map_or(-1, |i| i as i64)
}

/// openNURBS class -> the rhino3dm wrapper name Python reports (`type(geom).__name__`).
/// DERIVED: rhino3dm names its wrappers after the ON_ class without the prefix.
pub(crate) fn storage_type(class: &str) -> String {
    text(class.strip_prefix("ON_").unwrap_or(class))
}

/// MEASURED automation_tools.py `read_object_summary_row`: one object's summary row
/// (`ApplicationReader._object`, no revision token), None when no object has that id.
pub fn object_summary_row(doc: &Document, object_id: &str) -> Result<Option<Value>, &'static str> {
    let wanted = Id::parse_uuid(object_id).ok_or("invalid_arguments")?;
    if doc.object_ids().len() as u64 > MAX_SCAN {
        return Err("scan_limit");
    }
    Ok(doc.object(wanted).map(|o| object_row(doc, o)))
}

/// MEASURED: `ApplicationReader._object`.
pub(crate) fn object_row(doc: &Document, o: &Object) -> Value {
    let declared = o
        .geometry
        .user_string(REPRESENTATION_KEY)
        .unwrap_or("unknown");
    let master_present = o.master.is_some();
    let missing = declared == ANALYTIC_MASTER && !master_present;
    json!({
        "object_id": o.id.to_uuid_string(),
        "name": text(&o.attributes.name),
        "layer_index": layer_index(doc, o.attributes.layer),
        "storage_type": storage_type(&o.geometry.class),
        "representation_declared": declared,
        "master_present": master_present,
        "geometry_source": if missing { Value::Null } else if master_present { json!("occt_master") } else { json!("document_geometry") },
        "integrity": if missing { "missing_master" } else { "not_audited" },
    })
}

fn layer_row(doc: &Document, i: usize) -> Value {
    let l = &doc.layers()[i];
    json!({"layer_id":l.id.to_uuid_string(),"index":i,"name":text(&l.name),
        "parent_layer_id":l.parent.to_uuid_string(),"visible_local":l.visible,"locked_local":l.locked,
        "effective_flags":unavailable("inherited_flags_not_resolved")})
}

/// MEASURED: `ApplicationReader._page` (offset/limit, 48 KiB shell-reserved byte bound,
/// next_offset/truncated/truncation_reason).
fn page(
    key: &str,
    source: &str,
    total: usize,
    args: &Map<String, Value>,
    row: &dyn Fn(usize) -> Value,
) -> Value {
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let limit = args["limit"].as_u64().unwrap_or(1) as usize;
    let mut prov = provenance(source);
    prov["access"] = json!("indexed");
    let mut result = json!({key: [], "offset": offset, "limit": limit, "total_count": total,
        "next_offset": MAX_SCAN, "truncated": false, "truncation_reason": "offset_limit",
        "provenance": prov});
    let mut used = size(&result);
    let mut rows = Vec::new();
    let mut byte_limited = false;
    for index in offset..total.min(offset + limit) {
        let entry = row(index);
        let cost = size(&entry) + usize::from(!rows.is_empty());
        if used + cost > MAX_CONTEXT_BYTES {
            byte_limited = true;
            break;
        }
        rows.push(entry);
        used += cost;
    }
    let end = offset + rows.len();
    let more = end < total;
    result[key] = Value::Array(rows);
    result["truncated"] = json!(more);
    result["next_offset"] = if more && end as u64 <= MAX_SCAN {
        json!(end)
    } else {
        Value::Null
    };
    result["truncation_reason"] = if more && end as u64 > MAX_SCAN {
        json!("offset_limit")
    } else if byte_limited {
        json!("byte_limit")
    } else if more {
        json!("page_limit")
    } else {
        Value::Null
    };
    result
}

/// Inherited flags per layer via `automation_core::workspace::layer_flags`.
fn layer_flags(doc: &Document, targets: &[Id]) -> Result<Vec<Value>, &'static str> {
    use narwhal_automation::workspace::LayerRow;
    let rows = doc
        .layers()
        .iter()
        .map(|l| LayerRow {
            id: l.id.to_uuid_string(),
            parent_id: (l.parent != Id::NIL).then(|| l.parent.to_uuid_string()),
            visible: l.visible,
            locked: l.locked,
        })
        .collect();
    let keys: Vec<String> = targets.iter().map(|t| t.to_uuid_string()).collect();
    let mut map = match narwhal_automation::workspace::layer_flags(rows, keys.clone()) {
        Ok(Value::Object(m)) => m,
        _ => {
            return Ok(keys
                .iter()
                .map(|_| unavailable("native_layer_flags_unavailable"))
                .collect());
        }
    };
    Ok(keys
        .iter()
        .map(|k| {
            map.remove(k)
                .unwrap_or_else(|| unavailable("native_layer_flags_unavailable"))
        })
        .collect())
}

fn frame_value(f: &crate::Frame) -> Value {
    json!({"origin":f.origin,"xaxis":f.xaxis,"yaxis":f.yaxis,"zaxis":f.zaxis})
}

fn snapshot_value(v: Option<Value>) -> Value {
    match v {
        None => unavailable("workspace_snapshot_unavailable"),
        Some(value) => json!({"available":true,"value":value,
            "provenance":{"source":"workspace_snapshot","consistency":"live_not_snapshot","geometry_measured":false}}),
    }
}

pub(crate) fn read(
    auto: &mut HostAutomation,
    doc: &Document,
    facts: &HostFacts,
    tool: &str,
    args: &Map<String, Value>,
) -> Result<Value, &'static str> {
    let (units, tolerance) = doc.units();
    if !tolerance.is_finite() {
        return Err("read_failed");
    }
    let current_layer_index = facts.current_layer.map_or(-1, |l| layer_index(doc, l));
    match tool {
        "narwhal.capabilities" => {
            // MEASURED: the metadata reader projects the metadata_only manifest; the
            // modeling reader reports the modeling scope with the hooks it observed.
            use narwhal_automation::capability_manifest::{
                HostHooks, ManifestRequest, ReaderScope, mcp_entry_name, mcp_manifest,
            };
            let modeling = auto.modeling_enabled();
            let request = ManifestRequest {
                scope: if modeling {
                    ReaderScope::Modeling
                } else {
                    ReaderScope::MetadataOnly
                },
                hooks: if modeling {
                    // OBSERVED by this host: the approval card exists and narwhal.view is
                    // served; export and capture are not (named blockers). A tool this host
                    // does not implement is blocked below by the same test dispatch uses.
                    HostHooks {
                        modeling_review: true,
                        export_destination: false,
                        viewport_capture: false,
                        frame_view: true,
                        // OBSERVED: this host serves narwhal.ui_state and narwhal.show_panel.
                        ui_state: true,
                        history: true,
                        object_attributes: true,
                        sub_objects: true,
                        blocks: true,
                        events: true,
                        show_panel: true,
                        // narwhal.save is served (#1047); save_as/open/import are blocked
                        // below as not implemented.
                        file_actions: true,
                    }
                } else {
                    // These reads are served in every scope.
                    HostHooks {
                        history: true,
                        object_attributes: true,
                        sub_objects: true,
                        blocks: true,
                        events: true,
                        ..HostHooks::metadata_only()
                    }
                },
                local_review_required: modeling,
                expected_version: args
                    .get("expected_version")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32),
            };
            let mut out = mcp_manifest(&request).map_err(|code| {
                if code == "capability_manifest_unsupported_version" {
                    code
                } else {
                    "read_failed"
                }
            })?;
            // #1597: a tool this host admits only to refuse by name is not executable, and
            // says why with the code dispatch answers.
            let unimplemented: Vec<String> = auto
                .tools()
                .iter()
                .filter(|t| auto.refuses_as_unimplemented(t))
                .map(|t| mcp_entry_name(t))
                .collect();
            let mut any = false;
            for entry in out["entries"].as_array_mut().into_iter().flatten() {
                if entry["name"]
                    .as_str()
                    .is_some_and(|n| unimplemented.iter().any(|u| u == n))
                {
                    entry["executable"] = json!(false);
                    if let Some(b) = entry["blockers"].as_array_mut() {
                        b.push(json!("tool_not_implemented"));
                    }
                    any = true;
                }
            }
            if any && let Some(b) = out["blockers"].as_array_mut() {
                b.push(json!("tool_not_implemented"));
                b.sort_by(|x, y| x.as_str().cmp(&y.as_str()));
                b.dedup();
            }
            Ok(out)
        }
        "narwhal.application_info" => Ok(json!({
            "application_version": auto.version(),
            // The native host has no separate application runtime: always "".
            "host_runtime_version": "",
            // Deprecated alias of host_runtime_version, kept for one release (0.5.x).
            "blender_version": "",
            "permissions": {"read_only": true, "mutations": false},
        })),
        "narwhal.document_summary" => {
            let (angle_tolerance_degrees, relative_tolerance) = validated_extra_tolerances(doc)?;
            Ok(json!({
                "object_count": doc.object_ids().len(),
                "layer_count": doc.layers().len(),
                "unit_system": unit_name(units),
                "tolerance": tolerance,
                "angle_tolerance_degrees": angle_tolerance_degrees,
                "relative_tolerance": relative_tolerance,
                "current_layer_index": current_layer_index,
                "title": text(&facts.title),
                "modified": doc.is_modified(),
                "revision": auto.document_revision(doc, facts),
            }))
        }
        "narwhal.objects" => {
            let ids = doc.object_ids();
            Ok(page(
                "objects",
                "NarwhalModel.file.Objects",
                ids.len(),
                args,
                &|i| object_row(doc, doc.object(ids[i]).expect("ordered ids resolve")),
            ))
        }
        "narwhal.layers" => {
            let mut result = page(
                "layers",
                "NarwhalModel.file.Layers",
                doc.layers().len(),
                args,
                &|i| layer_row(doc, i),
            );
            // MEASURED: effective (inherited) flags from automation_core's parent-chain rule.
            let ids: Vec<Id> = result["layers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|r| r["layer_id"].as_str().and_then(Id::parse_uuid))
                .collect();
            if !ids.is_empty() {
                let flags = layer_flags(doc, &ids)?;
                for (row, f) in result["layers"]
                    .as_array_mut()
                    .into_iter()
                    .flatten()
                    .zip(flags)
                {
                    row["effective_flags"] = f;
                }
            }
            while result["layers"].as_array().is_some_and(|a| !a.is_empty())
                && size(&result) > MAX_CONTEXT_BYTES
            {
                result["layers"].as_array_mut().expect("array").pop();
                let end = result["offset"].as_u64().unwrap_or(0)
                    + result["layers"].as_array().map_or(0, |a| a.len() as u64);
                result["next_offset"] = if end <= MAX_SCAN {
                    json!(end)
                } else {
                    Value::Null
                };
                result["truncated"] = json!(true);
                result["truncation_reason"] = json!("byte_limit");
            }
            Ok(result)
        }
        // automation_core::groups owns identities, membership, truncation and JSON (as the
        // Blender path's _groups); this is the table traversal.
        "narwhal.groups" => {
            use narwhal_automation::groups::{
                GroupTableInput, GroupTableRow, ObjectGroupRow, discover_groups,
            };
            let offset = args
                .get("offset")
                .and_then(Value::as_u64)
                .ok_or("invalid_arguments")? as usize;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .ok_or("invalid_arguments")? as usize;
            let table = doc.groups();
            let end = table.len().min(offset.saturating_add(limit));
            let groups: Vec<GroupTableRow> = (offset..end)
                .map(|index| GroupTableRow {
                    index,
                    id: table[index].id.to_uuid_string(),
                    name: Some(table[index].name.clone()),
                    omitted_member_count: 0,
                    missing_member_count: 0,
                })
                .collect();
            if doc.object_ids().len() as u64 > MAX_SCAN {
                return Err("scan_limit");
            }
            let objects: Vec<ObjectGroupRow> = if offset < end {
                doc.objects()
                    .map(|o| ObjectGroupRow {
                        object_id: Some(o.id.to_uuid_string()),
                        group_indices: o
                            .attributes
                            .groups
                            .iter()
                            .filter_map(|g| table.iter().position(|t| t.id == *g))
                            .map(|i| i as i64)
                            .collect(),
                        missing: false,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            discover_groups(GroupTableInput {
                offset,
                limit,
                total_count: table.len(),
                total_objects: doc.object_ids().len(),
                groups,
                objects,
            })
        }
        "narwhal.workspace" => {
            let (angle_tolerance_degrees, relative_tolerance) = validated_extra_tolerances(doc)?;
            let mut result = json!({
                "unit_system": unit_name(units), "tolerance": tolerance,
                "angle_tolerance_degrees": angle_tolerance_degrees,
                "relative_tolerance": relative_tolerance,
                "current_layer_index": current_layer_index,
                "active_command": {"busy": facts.active_command.is_some(),
                    "name": facts.active_command.as_deref().map(text),
                    "phase": snapshot_value(facts.command_phase.as_deref().map(|p| json!(p.chars().take(64).collect::<String>())))},
                "cplane": snapshot_value(facts.cplane.as_ref().map(frame_value)),
                "view": snapshot_value(facts.view.as_ref().map(|v| json!({"name": text(&v.name), "projection": v.projection}))),
                "provenance": provenance("NarwhalModel/AppState.active_command"),
            });
            result["current_layer_effective"] =
                match facts.current_layer.filter(|l| doc.layer(*l).is_some()) {
                    Some(layer) => layer_flags(doc, &[layer])?.remove(0),
                    None => unavailable("current_layer_missing"),
                };
            Ok(result)
        }
        "narwhal.components" => {
            let mut v = match &facts.parts {
                Some(parts) => components(doc, parts)?,
                None => unavailable("component_snapshot_not_connected"),
            };
            v["document_revision"] = json!(auto.document_revision(doc, facts));
            v["provenance"] = provenance("component_snapshot");
            Ok(v)
        }
        "narwhal.selection_summary" => {
            if doc.object_ids().len() as u64 > MAX_SCAN {
                return Err("scan_limit");
            }
            let selected: Vec<Id> = doc
                .object_ids()
                .iter()
                .copied()
                .filter(|id| doc.selection().contains(id))
                .collect();
            let mut truncated = selected.len() > MAX_SELECTION;
            let mut result = json!({"scope":"whole_objects","objects":[],"truncated":false});
            let mut used = size(&result);
            let mut rows = Vec::new();
            for id in selected.iter().take(MAX_SELECTION) {
                let o = doc.object(*id).ok_or("selection_unavailable")?;
                let entry = json!({"object_id":id.to_uuid_string(),"name":text(&o.attributes.name),
                    "layer_index":layer_index(doc, o.attributes.layer)});
                let cost = size(&entry) + usize::from(!rows.is_empty());
                if used + cost > MAX_CONTEXT_BYTES {
                    truncated = true;
                    break;
                }
                rows.push(entry);
                used += cost;
            }
            result["objects"] = Value::Array(rows);
            result["truncated"] = json!(truncated);
            Ok(result)
        }
        "narwhal.object_summary" => {
            if doc.object_ids().len() as u64 > MAX_SCAN {
                return Err("scan_limit");
            }
            let wanted = args["object_id"]
                .as_str()
                .and_then(Id::parse_uuid)
                .ok_or("invalid_arguments")?;
            let o = doc.object(wanted).ok_or("object_not_found")?;
            let mut row = object_row(doc, o);
            // MEASURED: None when no registry witness exists (the native host has none yet).
            row["revision_token"] = Value::Null;
            Ok(row)
        }
        _ => Err("tool_not_allowed"),
    }
}

impl HostAutomation {
    pub(crate) fn modeling_enabled(&self) -> bool {
        self.tools().iter().any(|t| t == "narwhal.model")
    }
}

/// EXTENSION (#1259): at most this many UUIDs per call.
pub use narwhal_automation::catalog::MAX_ATTRIBUTE_IDS;
/// User text bytes (keys plus values) returned across one call; the rest is marked truncated.
pub const MAX_ATTRIBUTE_TEXT_BYTES: usize = 32 * 1024;

/// `narwhal.object_attributes`: name, layer, colour and user text for each requested object.
/// An unknown UUID is reported on its own row; it does not fail the call.
pub(crate) fn object_attributes(
    doc: &Document,
    args: &Map<String, Value>,
) -> Result<Value, &'static str> {
    let ids = args
        .get("object_ids")
        .and_then(Value::as_array)
        .filter(|_| args.len() == 1)
        .filter(|a| (1..=MAX_ATTRIBUTE_IDS).contains(&a.len()))
        .ok_or("invalid_arguments")?;
    let mut seen = std::collections::HashSet::new();
    let mut parsed = Vec::with_capacity(ids.len());
    for v in ids {
        let s = v
            .as_str()
            .filter(|s| is_uuid(s))
            .ok_or("invalid_arguments")?;
        if !seen.insert(s.to_ascii_lowercase()) {
            return Err("invalid_arguments");
        }
        parsed.push((s, Id::parse_uuid(s)));
    }
    let mut budget = MAX_ATTRIBUTE_TEXT_BYTES;
    let mut truncated = false;
    let rows: Vec<Value> = parsed
        .into_iter()
        .map(|(s, id)| {
            let Some(o) = id.and_then(|id| doc.object(id)) else {
                return json!({"object_id":s.to_ascii_lowercase(),"found":false});
            };
            let a = &o.attributes;
            let mut user_text = Map::new();
            let mut row_truncated = false;
            for (k, v) in &a.user_strings {
                if k.len() + v.len() > budget {
                    row_truncated = true;
                    continue;
                }
                budget -= k.len() + v.len();
                user_text.insert(k.clone(), json!(v));
            }
            truncated |= row_truncated;
            json!({"object_id":o.id.to_uuid_string(),"found":true,"name":text(&a.name),
                "layer_id":a.layer.to_uuid_string(),"color":a.color,
                "color_source": match a.color_source { 1 => "object", 2 => "material", 3 => "parent", _ => "layer" },
                "visible":a.visible,"user_text":user_text,"user_text_truncated":row_truncated})
        })
        .collect();
    Ok(
        json!({"objects":rows,"truncated":truncated,"provenance":provenance("host_document_attributes")}),
    )
}

/// Selected parts returned by one `narwhal.components` read; the rest is marked truncated.
pub const MAX_COMPONENTS: usize = 64;

/// `narwhal.components` (#83): the selected faces, edges and vertices in pick order. A part is
/// named by its object, its kind, its index and the `source_revision` of
/// `narwhal.sub_objects`. One that the exact shape does not number has a code, never a guess.
fn components(doc: &Document, parts: &[crate::SelectedPart]) -> Result<Value, &'static str> {
    use std::collections::HashMap;
    // Measured once per object, and once per kind of it.
    let mut shapes: HashMap<Id, Option<String>> = HashMap::new();
    let mut totals: HashMap<(Id, u32), u64> = HashMap::new();
    let mut rows = Vec::new();
    for part in parts.iter().take(MAX_COMPONENTS) {
        let id = part.object;
        let mut row = json!({"object_id":id.to_uuid_string(),"kind":match part.kind {
            SubObjectKind::Face => "faces",
            SubObjectKind::Edge => "edges",
            SubObjectKind::Vertex => "vertices",
        }});
        let found = if doc.object(id).is_none() {
            Err("object_not_found")
        } else if let Some(index) = part.index
            && let Some(revision) = shapes
                .entry(id)
                .or_insert_with(|| doc.shape_revision(id).ok())
        {
            let total = *totals.entry((id, part.kind as u32)).or_insert_with(|| {
                doc.sub_objects(id, part.kind, 0, 1)
                    .ok()
                    .and_then(|p| p["total"].as_u64())
                    .unwrap_or(0)
            });
            if (1..=total).contains(&u64::from(index)) {
                Ok((index, revision.clone()))
            } else {
                Err("sub_object_not_found")
            }
        } else {
            Err("exact_geometry_required")
        };
        match found {
            Ok((index, revision)) => {
                row["available"] = json!(true);
                row["index"] = json!(index);
                row["source_revision"] = json!(revision);
            }
            Err(code) => {
                row["available"] = json!(false);
                row["code"] = json!(code);
            }
        }
        rows.push(row);
    }
    Ok(
        json!({"available":true,"components":rows,"total_count":parts.len(),
        "truncated":parts.len() > MAX_COMPONENTS}),
    )
}

/// Neighbour indices returned per list of one row; the rest is marked truncated.
pub const MAX_NEIGHBOURS: usize = 64;

/// `narwhal.sub_objects`: one page of an object's exact faces, edges or vertices, measured by
/// the kernel (never on display triangles). `source_revision` pins every index of the reply.
pub(crate) fn sub_objects(
    doc: &Document,
    args: &Map<String, Value>,
) -> Result<Value, &'static str> {
    narwhal_automation::catalog::validate_read("narwhal.sub_objects", args)?;
    let object_id = args["object_id"].as_str().ok_or("invalid_arguments")?;
    let id = Id::parse_uuid(object_id).ok_or("invalid_arguments")?;
    if doc.object(id).is_none() {
        return Err("object_not_found");
    }
    let key = args["kind"].as_str().ok_or("invalid_arguments")?;
    let kind = match key {
        "faces" => SubObjectKind::Face,
        "edges" => SubObjectKind::Edge,
        _ => SubObjectKind::Vertex,
    };
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let limit = args["limit"].as_u64().unwrap_or(1) as usize;
    let measured = doc
        .shape_revision(id)
        .and_then(|revision| Ok((revision, doc.sub_objects(id, kind, offset, limit)?)));
    let Ok((revision, parts)) = measured else {
        return Ok(
            json!({"object_id":id.to_uuid_string(),"kind":key,"available":false,
            "code":"exact_geometry_required"}),
        );
    };
    let total = parts["total"].as_u64().ok_or("read_failed")? as usize;
    let mut out = page(key, "exact_kernel_topology", total, args, &|index| {
        let mut row = parts["rows"][index - offset].clone();
        for list in ["faces", "edges", "vertices"] {
            if let Some(ids) = row[list].as_array_mut()
                && ids.len() > MAX_NEIGHBOURS
            {
                ids.truncate(MAX_NEIGHBOURS);
                row[format!("{list}_truncated")] = json!(true);
            }
        }
        row
    });
    out["available"] = json!(true);
    out["object_id"] = json!(id.to_uuid_string());
    out["kind"] = json!(key);
    out["source_revision"] = json!(revision);
    out["units"] = json!(unit_name(doc.units().0));
    out["provenance"]["geometry_measured"] = json!(true);
    Ok(out)
}

/// Most member IDs and nested definitions listed on one block definition row.
pub const MAX_BLOCK_ROW_MEMBERS: usize = 64;
pub const MAX_BLOCK_ROW_NESTED: usize = 32;

/// `narwhal.blocks` / `narwhal.block_instances` (#1260). A definition's members are stored
/// relative to its base point, so the base point in definition coordinates is the origin and
/// each instance's transform carries the placement.
pub(crate) fn blocks(
    doc: &Document,
    tool: &str,
    args: &Map<String, Value>,
) -> Result<Value, &'static str> {
    narwhal_automation::catalog::validate_read(tool, args)?;
    let ids = doc.object_ids();
    if ids.len() as u64 > MAX_SCAN {
        return Err("scan_limit");
    }
    let definitions = doc.blocks();
    let name_of = |id: Id| {
        definitions
            .iter()
            .find(|b| b.id == id)
            .map(|b| text(&b.name))
    };
    let member_of: std::collections::HashMap<Id, Id> = definitions
        .iter()
        .flat_map(|b| b.members.iter().map(move |m| (*m, b.id)))
        .collect();
    // Every instance in the document, with the definition it is a member of (if any).
    let instances: Vec<(&Object, Id, [f64; 16])> = ids
        .iter()
        .filter_map(|id| doc.object(*id))
        .filter_map(|o| {
            let i = o.geometry.instance.as_ref()?;
            Some((o, i.definition, i.xform))
        })
        .collect();
    if tool == "narwhal.block_instances" {
        return Ok(page(
            "instances",
            "host_document_block_instances",
            instances.len(),
            args,
            &|i| {
                let (o, definition, x) = &instances[i];
                json!({"object_id":o.id.to_uuid_string(),
                    "definition_id":definition.to_uuid_string(),
                    "definition_name":name_of(*definition),
                    "name":text(&o.attributes.name),
                    "layer_index":layer_index(doc, o.attributes.layer),
                    "member_of_definition_id":member_of.get(&o.id).map(Id::to_uuid_string),
                    "transform":[x[0..4], x[4..8], x[8..12], x[12..16]]})
            },
        ));
    }
    Ok(page(
        "definitions",
        "host_document_block_definitions",
        definitions.len(),
        args,
        &|i| {
            let b = &definitions[i];
            let mut nested: Vec<(Id, usize)> = Vec::new();
            let (mut top, mut inside) = (0usize, 0usize);
            for (o, definition, _) in &instances {
                if *definition == b.id {
                    if member_of.contains_key(&o.id) {
                        inside += 1;
                    } else {
                        top += 1;
                    }
                }
                if member_of.get(&o.id) == Some(&b.id) {
                    match nested.iter_mut().find(|n| n.0 == *definition) {
                        Some(n) => n.1 += 1,
                        None => nested.push((*definition, 1)),
                    }
                }
            }
            let members: Vec<String> = b
                .members
                .iter()
                .take(MAX_BLOCK_ROW_MEMBERS)
                .map(Id::to_uuid_string)
                .collect();
            let children: Vec<Value> = nested
                .iter()
                .take(MAX_BLOCK_ROW_NESTED)
                .map(|(id, count)| {
                    json!({"definition_id":id.to_uuid_string(),"name":name_of(*id),"count":count})
                })
                .collect();
            json!({"definition_id":b.id.to_uuid_string(),"name":text(&b.name),
                "member_count":b.members.len(),"base_point":[0.0, 0.0, 0.0],
                "member_ids":members,"members_truncated":b.members.len() > MAX_BLOCK_ROW_MEMBERS,
                "nested":children,"nested_truncated":nested.len() > MAX_BLOCK_ROW_NESTED,
                "instance_count":top,"nested_instance_count":inside})
        },
    ))
}

/// EXTENSION (#1258): most records returned per list.
pub const MAX_HISTORY_STEPS: usize = 64;

/// `narwhal.history`: the Undo and Redo records with stable step IDs. `undo` is oldest first
/// and ends at the current position; `redo` lists what Redo would apply, nearest first.
pub(crate) fn history(doc: &Document, args: &Map<String, Value>) -> Result<Value, &'static str> {
    if !args.is_empty() {
        return Err("invalid_arguments");
    }
    let (undo, redo) = doc.history_steps();
    let rows = |v: &[(u64, &str)], from_end: bool| -> Vec<Value> {
        let take: Vec<&(u64, &str)> = if from_end {
            v.iter()
                .skip(v.len().saturating_sub(MAX_HISTORY_STEPS))
                .collect()
        } else {
            v.iter().take(MAX_HISTORY_STEPS).collect()
        };
        take.into_iter()
            .map(|(id, name)| json!({"step_id":id,"label":text(name)}))
            .collect()
    };
    Ok(json!({
        "undo": rows(&undo, true), "undo_total": undo.len(), "undo_truncated": undo.len() > MAX_HISTORY_STEPS,
        "redo": rows(&redo, false), "redo_total": redo.len(), "redo_truncated": redo.len() > MAX_HISTORY_STEPS,
        "current_step_id": undo.last().map(|(id, _)| json!(id)).unwrap_or(Value::Null),
        "provenance": provenance("host_document_history"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use narwhal_automation::document_settings::UNIT_SCALE_MM;

    #[test]
    fn unit_code_roundtrips_all_24_fixed_units_and_refuses_placeholders() {
        for (name, _) in UNIT_SCALE_MM {
            let code = unit_code(name).expect(name);
            let round = unit_name(code);
            assert!(
                round == name
                    || (name == "PrinterPoints" && round == "PrintersPoints")
                    || (name == "PrinterPicas" && round == "PrintersPicas"),
                "{name} -> {code} -> {round}"
            );
        }
        assert_eq!(unit_code("PrintersPoints"), Some(20));
        assert_eq!(unit_code("PrintersPicas"), Some(21));
        for refused in ["None", "Unset", "CustomUnits", "Furlongs", ""] {
            assert_eq!(unit_code(refused), None, "{refused}");
        }
    }
}
