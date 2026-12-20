//! OURS: bounded document-layer inheritance, not viewport/display visibility.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MAX_LAYERS: usize = 512;
const MAX_TARGETS: usize = 32;
const MAX_ANCESTORS: usize = 64;
pub const MAX_LAYER_NAME_BYTES: usize = 96;
pub const MAX_VIEW_NAME_CHARS: usize = 256;
pub const MAX_COMMAND_PHASE_CHARS: usize = 64;
const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViewProjection {
    #[serde(rename = "PERSP")]
    Persp,
    #[serde(rename = "ORTHO")]
    Ortho,
    #[serde(rename = "CAMERA")]
    Camera,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CPlaneFrame {
    pub origin: [f64; 3],
    pub xaxis: [f64; 3],
    pub yaxis: [f64; 3],
    pub zaxis: [f64; 3],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceView {
    pub name: String,
    pub projection: ViewProjection,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceSnapshot {
    pub cplane: Option<CPlaneFrame>,
    pub view: Option<WorkspaceView>,
    pub command_phase: Option<String>,
}

fn validate_vec3(value: &Value) -> Result<[f64; 3], &'static str> {
    let items = value.as_array().ok_or("invalid_workspace_cplane_vector")?;
    if items.len() != 3 {
        return Err("invalid_workspace_cplane_vector");
    }
    let mut out = [0.0f64; 3];
    for (idx, item) in items.iter().enumerate() {
        let number = item
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or("invalid_workspace_coordinate")?;
        if let Some(slot) = out.get_mut(idx) {
            *slot = number;
        }
    }
    Ok(out)
}

fn validate_cplane(value: &Value) -> Result<Option<CPlaneFrame>, &'static str> {
    if value.is_null() {
        return Ok(None);
    }
    let map = value.as_object().ok_or("invalid_workspace_cplane")?;
    if map.len() != 4 {
        return Err("invalid_workspace_cplane");
    }
    let origin = map
        .get("origin")
        .ok_or("invalid_workspace_cplane")
        .and_then(validate_vec3)?;
    let xaxis = map
        .get("xaxis")
        .ok_or("invalid_workspace_cplane")
        .and_then(validate_vec3)?;
    let yaxis = map
        .get("yaxis")
        .ok_or("invalid_workspace_cplane")
        .and_then(validate_vec3)?;
    let zaxis = map
        .get("zaxis")
        .ok_or("invalid_workspace_cplane")
        .and_then(validate_vec3)?;
    Ok(Some(CPlaneFrame {
        origin,
        xaxis,
        yaxis,
        zaxis,
    }))
}

fn validate_view(value: &Value) -> Result<Option<WorkspaceView>, &'static str> {
    if value.is_null() {
        return Ok(None);
    }
    let map = value.as_object().ok_or("invalid_workspace_view")?;
    if map.len() != 2 {
        return Err("invalid_workspace_view");
    }
    let name = map
        .get("name")
        .and_then(Value::as_str)
        .ok_or("invalid_workspace_view")?;
    if name.chars().count() > MAX_VIEW_NAME_CHARS {
        return Err("workspace_view_name_too_long");
    }
    let projection_raw = map
        .get("projection")
        .and_then(Value::as_str)
        .ok_or("invalid_workspace_view_projection")?;
    let projection = match projection_raw {
        "PERSP" => ViewProjection::Persp,
        "ORTHO" => ViewProjection::Ortho,
        "CAMERA" => ViewProjection::Camera,
        _ => return Err("invalid_workspace_view_projection"),
    };
    Ok(Some(WorkspaceView {
        name: name.to_owned(),
        projection,
    }))
}

fn validate_command_phase(value: &Value) -> Result<Option<String>, &'static str> {
    if value.is_null() {
        return Ok(None);
    }
    let phase = value.as_str().ok_or("invalid_workspace_command_phase")?;
    if phase.chars().count() > MAX_COMMAND_PHASE_CHARS {
        return Err("workspace_command_phase_too_long");
    }
    Ok(Some(phase.to_owned()))
}

/// Validate a live UI workspace snapshot (`None` or `{cplane, view, command_phase}`).
///
/// Enforces exact object keys, finite 3-element coordinate vectors (never
/// booleans), bounded view name (`<= 256` Unicode scalar values) and projection
/// enum (`PERSP | ORTHO | CAMERA`), and bounded command phase (`<= 64` Unicode
/// scalar values). Returns a freshly serialized copy on success so callers
/// never alias raw input objects.
pub fn validate_workspace_snapshot(snapshot: &Value) -> Result<Value, &'static str> {
    if snapshot.is_null() {
        return Ok(Value::Null);
    }
    let map = snapshot.as_object().ok_or("invalid_workspace_snapshot")?;
    if map.len() != 3 {
        return Err("invalid_workspace_snapshot");
    }
    let cplane_raw = map.get("cplane").ok_or("invalid_workspace_snapshot")?;
    let view_raw = map.get("view").ok_or("invalid_workspace_snapshot")?;
    let phase_raw = map
        .get("command_phase")
        .ok_or("invalid_workspace_snapshot")?;
    let validated = WorkspaceSnapshot {
        cplane: validate_cplane(cplane_raw)?,
        view: validate_view(view_raw)?,
        command_phase: validate_command_phase(phase_raw)?,
    };
    serde_json::to_value(validated).map_err(|_| "invalid_workspace_snapshot")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerRow {
    pub id: String,
    pub parent_id: Option<String>,
    pub visible: bool,
    pub locked: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedLayerRow {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub visible: bool,
    pub locked: bool,
}

pub fn valid_layer_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.len() <= MAX_LAYER_NAME_BYTES
        && !name.chars().any(char::is_control)
        && !name.contains("::")
}

// A root is explicit null, never an omitted parent field.
pub(crate) fn explicit_parent<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)
}

pub fn valid_parent_id(id: &str) -> bool {
    crate::catalog::uuid(id) && !id.eq_ignore_ascii_case(NIL_UUID)
}

/// Compute inherited flags from supplied document metadata only.
///
/// UUID identity is case-insensitive; output keys retain target spelling. Repeated
/// identical targets share one object entry. Roots have `parent_id: None`; this
/// function does not interpret a nil UUID as a root marker.
///
/// Input limits, invalid UUIDs and duplicate layer identities reject the entire
/// call. Missing targets/parents, cycles and paths exceeding 64 ancestors produce
/// an unavailable entry for that target. The target itself is not an ancestor.
/// No short circuit on hidden/locked flags may conceal a broken parent chain.
pub fn layer_flags(layers: Vec<LayerRow>, targets: Vec<String>) -> Result<Value, &'static str> {
    if layers.len() > MAX_LAYERS {
        return Err("too_many_layers");
    }
    if targets.len() > MAX_TARGETS {
        return Err("too_many_targets");
    }
    let mut index = BTreeMap::new();
    for mut layer in layers {
        if !crate::catalog::uuid(&layer.id) {
            return Err("invalid_layer_id");
        }
        if layer
            .parent_id
            .as_deref()
            .is_some_and(|id| !crate::catalog::uuid(id))
        {
            return Err("invalid_parent_id");
        }
        layer.id.make_ascii_lowercase();
        if let Some(parent) = &mut layer.parent_id {
            parent.make_ascii_lowercase();
        }
        if index.insert(layer.id.clone(), layer).is_some() {
            return Err("duplicate_layer_id");
        }
    }
    if targets.iter().any(|id| !crate::catalog::uuid(id)) {
        return Err("invalid_target_id");
    }
    let mut result = Map::new();
    for target in targets {
        let flags = match inherited_flags(&index, &target.to_ascii_lowercase()) {
            Ok((visible, locked)) => json!({
                "available": true,
                "visible": visible,
                "locked": locked,
                "source": "document_layer_parent_chain",
            }),
            Err(reason) => json!({"available": false, "reason": reason}),
        };
        result.insert(target, flags);
    }
    Ok(Value::Object(result))
}

fn inherited_flags(
    index: &BTreeMap<String, LayerRow>,
    target: &str,
) -> Result<(bool, bool), &'static str> {
    let (visible, locked, _) = inherited_flags_with_depth(index, target)?;
    Ok((visible, locked))
}

fn inherited_flags_with_depth(
    index: &BTreeMap<String, LayerRow>,
    target: &str,
) -> Result<(bool, bool, usize), &'static str> {
    let mut current = target;
    let mut visited = BTreeSet::new();
    let mut ancestors = 0;
    let mut visible = true;
    let mut locked = false;
    loop {
        if !visited.insert(current) {
            return Err("cycle");
        }
        let layer = index.get(current).ok_or(if ancestors == 0 {
            "unknown_target"
        } else {
            "missing_parent"
        })?;
        visible &= layer.visible;
        locked |= layer.locked;
        let Some(parent) = layer.parent_id.as_deref() else {
            return Ok((visible, locked, ancestors));
        };
        if ancestors == MAX_ANCESTORS {
            return Err("depth_limit");
        }
        ancestors += 1;
        current = parent;
    }
}

fn map_parent_chain_error<T>(result: Result<T, &'static str>) -> Result<T, &'static str> {
    result.map_err(|err| match err {
        "unknown_target" => "parent_layer_not_found",
        "missing_parent" => "parent_chain_broken",
        "cycle" => "parent_cycle",
        "depth_limit" => "layer_depth_limit",
        other => other,
    })
}

type NamedLayerTables = (
    BTreeMap<String, LayerRow>,
    BTreeMap<String, (Option<String>, String)>,
);

fn build_named_layer_tables(layers: Vec<NamedLayerRow>) -> Result<NamedLayerTables, &'static str> {
    let mut index = BTreeMap::new();
    let mut names = BTreeMap::new();
    for layer in layers {
        if !valid_parent_id(&layer.id) {
            return Err("invalid_layer_id");
        }
        if layer
            .parent_id
            .as_deref()
            .is_some_and(|id| !crate::catalog::uuid(id))
        {
            return Err("invalid_parent_id");
        }
        let id = layer.id.to_ascii_lowercase();
        let parent = layer.parent_id.map(|p| p.to_ascii_lowercase());
        if index
            .insert(
                id.clone(),
                LayerRow {
                    id: id.clone(),
                    parent_id: parent.clone(),
                    visible: layer.visible,
                    locked: layer.locked,
                },
            )
            .is_some()
        {
            return Err("duplicate_layer_id");
        }
        names.insert(id, (parent, layer.name));
    }
    Ok((index, names))
}

/// Validate creating one empty layer against the live document layer table.
///
/// Enforces bounded names, explicit parent/root (`None` for root; nil UUID is
/// refused), table and depth limits, sibling name uniqueness (case-insensitive),
/// and inherited lock/visibility policy (never bypassing a locked or hidden
/// parent or ancestor).
pub fn validate_create_layer(
    layers: Vec<NamedLayerRow>,
    name: &str,
    parent_id: Option<&str>,
) -> Result<Value, &'static str> {
    if !valid_layer_name(name) {
        return Err("invalid_layer_name");
    }
    if let Some(pid) = parent_id
        && !valid_parent_id(pid)
    {
        return Err("invalid_parent_id");
    }
    if layers.len() > MAX_LAYERS {
        return Err("too_many_layers");
    }
    if layers.len() == MAX_LAYERS {
        return Err("layer_limit_reached");
    }
    let (index, names) = build_named_layer_tables(layers)?;
    let normalized_parent = parent_id.map(str::to_ascii_lowercase);
    let depth = if let Some(pid) = normalized_parent.as_deref() {
        let (visible, locked, ancestors) =
            map_parent_chain_error(inherited_flags_with_depth(&index, pid))?;
        if ancestors >= MAX_ANCESTORS {
            return Err("layer_depth_limit");
        }
        if locked {
            return Err("parent_layer_locked");
        }
        if !visible {
            return Err("parent_layer_hidden");
        }
        ancestors + 1
    } else {
        0
    };
    let needle = name.to_lowercase();
    if names.values().any(|(parent, existing)| {
        *parent == normalized_parent && existing.trim().to_lowercase() == needle
    }) {
        return Err("duplicate_layer_name");
    }
    Ok(json!({
        "allowed": true,
        "name": name,
        "parent_id": normalized_parent,
        "visible": true,
        "locked": false,
        "inherited_visible": true,
        "inherited_locked": false,
        "depth": depth,
        "source": "document_layer_parent_chain",
    }))
}

pub struct UpdateLayerInput<'a> {
    pub layers: Vec<NamedLayerRow>,
    pub current_layer_id: Option<&'a str>,
    pub layer_id: &'a str,
    pub name: Option<&'a str>,
    pub color: Option<[u8; 3]>,
    pub visible: Option<bool>,
    pub locked: Option<bool>,
    pub make_current: Option<bool>,
}

/// Validate updating one existing layer (rename, color, visibility, lock, or
/// making it the current layer) against the live document layer table.
///
/// Enforces bounded names, sibling name uniqueness (case-insensitive, excluding
/// the target layer itself), and the application rule that the current layer
/// cannot be hidden or locked (including inherited ancestor states and
/// simultaneous `make_current` combinations).
pub fn validate_update_layer(input: UpdateLayerInput<'_>) -> Result<Value, &'static str> {
    if !valid_parent_id(input.layer_id) {
        return Err("invalid_layer_id");
    }
    if input.name.is_none()
        && input.color.is_none()
        && input.visible.is_none()
        && input.locked.is_none()
        && input.make_current != Some(true)
    {
        return Err("empty_layer_update");
    }
    if let Some(name) = input.name
        && !valid_layer_name(name)
    {
        return Err("invalid_layer_name");
    }
    if input.make_current == Some(true) && input.visible == Some(false) {
        return Err("current_layer_cannot_be_hidden");
    }
    if input.make_current == Some(true) && input.locked == Some(true) {
        return Err("current_layer_cannot_be_locked");
    }
    let current_id = input.current_layer_id.ok_or("current_layer_not_found")?;
    if !valid_parent_id(current_id) {
        return Err("invalid_current_layer_id");
    }
    if input.layers.len() > MAX_LAYERS {
        return Err("too_many_layers");
    }
    let (mut index, names) = build_named_layer_tables(input.layers)?;
    let canon_id = input.layer_id.to_ascii_lowercase();
    let current_canon = current_id.to_ascii_lowercase();
    if !index.contains_key(&current_canon) {
        return Err("current_layer_not_found");
    }
    let (target_parent, existing_name, orig_visible, orig_locked) = {
        let row = index.get(&canon_id).ok_or("layer_not_found")?;
        let (_, existing_name) = names.get(&canon_id).ok_or("layer_not_found")?;
        (
            row.parent_id.clone(),
            existing_name.as_str(),
            row.visible,
            row.locked,
        )
    };
    if let Some(new_name) = input.name {
        let needle = new_name.to_lowercase();
        if names.iter().any(|(id, (parent, existing))| {
            id != &canon_id && *parent == target_parent && existing.trim().to_lowercase() == needle
        }) {
            return Err("duplicate_layer_name");
        }
    }
    let next_visible = input.visible.unwrap_or(orig_visible);
    let next_locked = input.locked.unwrap_or(orig_locked);
    let is_currently_current = current_canon == canon_id;
    let will_be_current = is_currently_current || input.make_current == Some(true);
    if (input.make_current == Some(true) || input.visible == Some(false))
        && will_be_current
        && !next_visible
    {
        return Err("current_layer_cannot_be_hidden");
    }
    if (input.make_current == Some(true) || input.locked == Some(true))
        && will_be_current
        && next_locked
    {
        return Err("current_layer_cannot_be_locked");
    }
    if let Some(row) = index.get_mut(&canon_id) {
        row.visible = next_visible;
        row.locked = next_locked;
    }
    let (inherited_visible, inherited_locked, depth) =
        map_parent_chain_error(inherited_flags_with_depth(&index, &canon_id))?;
    let effective_current = if input.make_current == Some(true) {
        canon_id.as_str()
    } else {
        current_canon.as_str()
    };
    if input.make_current == Some(true)
        || input.visible == Some(false)
        || input.locked == Some(true)
    {
        let (cur_vis, cur_lock, _) =
            map_parent_chain_error(inherited_flags_with_depth(&index, effective_current))?;
        if !cur_vis {
            return Err("current_layer_cannot_be_hidden");
        }
        if cur_lock {
            return Err("current_layer_cannot_be_locked");
        }
    }
    let next_name = input.name.unwrap_or(existing_name);
    Ok(json!({
        "allowed": true,
        "layer_id": canon_id,
        "name": next_name,
        "parent_id": target_parent,
        "color": input.color,
        "visible": next_visible,
        "locked": next_locked,
        "make_current": input.make_current == Some(true),
        "is_current": will_be_current,
        "inherited_visible": inherited_visible,
        "inherited_locked": inherited_locked,
        "depth": depth,
        "source": "document_layer_parent_chain",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "aaaaaaaa-0000-0000-0000-000000000001";
    const CHILD: &str = "bbbbbbbb-0000-0000-0000-000000000002";
    const SIBLING: &str = "cccccccc-0000-0000-0000-000000000003";
    const LEAF: &str = "dddddddd-0000-0000-0000-000000000004";
    const MISSING: &str = "eeeeeeee-0000-0000-0000-000000000005";

    fn row(id: &str, parent: Option<&str>, visible: bool, locked: bool) -> LayerRow {
        LayerRow {
            id: id.into(),
            parent_id: parent.map(str::to_owned),
            visible,
            locked,
        }
    }

    fn targets(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).into()).collect()
    }

    #[test]
    fn literal_hierarchy_inherits_hidden_and_locked_ancestors() {
        let result = layer_flags(
            vec![
                row(LEAF, Some(CHILD), true, false),
                row(CHILD, Some(ROOT), true, true),
                row(ROOT, None, false, false),
            ],
            targets(&[LEAF, CHILD, ROOT]),
        )
        .unwrap();
        assert_eq!(
            result,
            json!({
                "dddddddd-0000-0000-0000-000000000004": {
                    "available": true, "visible": false, "locked": true,
                    "source": "document_layer_parent_chain"
                },
                "bbbbbbbb-0000-0000-0000-000000000002": {
                    "available": true, "visible": false, "locked": true,
                    "source": "document_layer_parent_chain"
                },
                "aaaaaaaa-0000-0000-0000-000000000001": {
                    "available": true, "visible": false, "locked": false,
                    "source": "document_layer_parent_chain"
                }
            })
        );
    }

    #[test]
    fn siblings_do_not_leak_local_flags_or_accumulators() {
        let result = layer_flags(
            vec![
                row(ROOT, None, true, false),
                row(CHILD, Some(ROOT), false, true),
                row(SIBLING, Some(ROOT), true, false),
            ],
            targets(&[CHILD, SIBLING, ROOT]),
        )
        .unwrap();
        assert_eq!(
            result[CHILD],
            json!({
                "available": true, "visible": false, "locked": true,
                "source": "document_layer_parent_chain"
            })
        );
        let unaffected = json!({
            "available": true, "visible": true, "locked": false,
            "source": "document_layer_parent_chain"
        });
        assert_eq!(result[SIBLING], unaffected);
        assert_eq!(result[ROOT], unaffected);
    }

    #[test]
    fn unknown_target_and_missing_parent_are_distinct_and_per_target() {
        let result = layer_flags(
            vec![
                row(ROOT, None, true, false),
                row(CHILD, Some(MISSING), false, true),
            ],
            targets(&[MISSING, CHILD, ROOT]),
        )
        .unwrap();
        assert_eq!(
            result[MISSING],
            json!({"available": false, "reason": "unknown_target"})
        );
        // Already hidden AND locked is not permission to skip a missing ancestor.
        assert_eq!(
            result[CHILD],
            json!({"available": false, "reason": "missing_parent"})
        );
        assert_eq!(
            result[ROOT],
            json!({
                "available": true, "visible": true, "locked": false,
                "source": "document_layer_parent_chain"
            })
        );
    }

    #[test]
    fn self_cycle_and_cycle_above_target_have_no_default_flags() {
        let result = layer_flags(
            vec![
                row(ROOT, Some(ROOT), false, true),
                row(CHILD, Some(SIBLING), true, false),
                row(SIBLING, Some(CHILD), true, false),
                row(LEAF, Some(CHILD), true, false),
            ],
            targets(&[ROOT, CHILD, LEAF]),
        )
        .unwrap();
        for id in [ROOT, CHILD, LEAF] {
            assert_eq!(result[id], json!({"available": false, "reason": "cycle"}));
        }
    }

    fn numbered_id(n: usize) -> String {
        format!("00000000-0000-0000-0000-{n:012x}")
    }

    fn chain(count: usize) -> Vec<LayerRow> {
        (1..=count)
            .map(|n| LayerRow {
                id: numbered_id(n),
                parent_id: (n > 1).then(|| numbered_id(n - 1)),
                visible: n != 1,
                locked: n == 1,
            })
            .collect()
    }

    #[test]
    fn exactly_64_ancestors_succeed_but_65_are_unavailable() {
        // Literal sizes intentionally do not depend on MAX_ANCESTORS.
        let at_limit = numbered_id(65);
        let too_deep = numbered_id(66);
        let result = layer_flags(chain(66), vec![at_limit.clone(), too_deep.clone()]).unwrap();
        assert_eq!(
            result[&at_limit],
            json!({
                "available": true, "visible": false, "locked": true,
                "source": "document_layer_parent_chain"
            })
        );
        assert_eq!(
            result[&too_deep],
            json!({"available": false, "reason": "depth_limit"})
        );
    }

    #[test]
    fn layer_and_target_limits_are_inclusive_and_checked_before_deduplication() {
        let rows = (1..=512)
            .map(|n| row(&numbered_id(n), None, true, false))
            .collect();
        let ids: Vec<String> = (1..=32).map(numbered_id).collect();
        let result = layer_flags(rows, ids).unwrap();
        assert_eq!(result.as_object().unwrap().len(), 32);
        assert_eq!(layer_flags(chain(513), vec![]), Err("too_many_layers"));
        assert_eq!(
            layer_flags(vec![], vec![ROOT.into(); 33]),
            Err("too_many_targets")
        );
    }

    #[test]
    fn duplicate_layer_ids_are_refused_even_without_targets() {
        assert_eq!(
            layer_flags(
                vec![row(ROOT, None, true, false), row(ROOT, None, false, true)],
                vec![],
            ),
            Err("duplicate_layer_id")
        );
        assert_eq!(
            layer_flags(
                vec![
                    row(ROOT, None, true, false),
                    row(&ROOT.to_ascii_uppercase(), None, true, false)
                ],
                vec![],
            ),
            Err("duplicate_layer_id")
        );
    }

    #[test]
    fn uuid_identity_is_case_insensitive_but_target_keys_are_preserved() {
        let upper_root = ROOT.to_ascii_uppercase();
        let upper_child = CHILD.to_ascii_uppercase();
        let result = layer_flags(
            vec![
                row(&upper_root, None, false, true),
                row(CHILD, Some(ROOT), true, false),
            ],
            vec![upper_child.clone(), CHILD.into()],
        )
        .unwrap();
        assert_eq!(result.as_object().unwrap().len(), 2);
        for id in [&upper_child[..], CHILD] {
            assert_eq!(
                result[id],
                json!({
                    "available": true, "visible": false, "locked": true,
                    "source": "document_layer_parent_chain"
                })
            );
        }
    }

    #[test]
    fn invalid_ids_reject_the_call_including_unreferenced_rows() {
        for invalid in [
            "",
            "not-a-uuid",
            "aaaaaaaa0000-0000-0000-000000000001",
            "gaaaaaaa-0000-0000-0000-000000000001",
        ] {
            assert_eq!(
                layer_flags(vec![row(invalid, None, true, false)], vec![]),
                Err("invalid_layer_id")
            );
            assert_eq!(
                layer_flags(vec![row(ROOT, Some(invalid), true, false)], vec![]),
                Err("invalid_parent_id")
            );
            assert_eq!(
                layer_flags(vec![], vec![invalid.into()]),
                Err("invalid_target_id")
            );
        }
    }

    #[test]
    fn nil_parent_is_not_silently_treated_as_root() {
        let result = layer_flags(
            vec![row(
                ROOT,
                Some("00000000-0000-0000-0000-000000000000"),
                true,
                false,
            )],
            targets(&[ROOT]),
        )
        .unwrap();
        assert_eq!(
            result[ROOT],
            json!({"available": false, "reason": "missing_parent"})
        );
    }

    #[test]
    fn empty_and_repeated_targets_have_object_results() {
        assert_eq!(layer_flags(vec![], vec![]), Ok(json!({})));
        let result = layer_flags(vec![], targets(&[ROOT, ROOT])).unwrap();
        assert_eq!(
            result,
            json!({
                "aaaaaaaa-0000-0000-0000-000000000001": {
                    "available": false, "reason": "unknown_target"
                }
            })
        );
    }

    #[test]
    fn deserialize_accepts_only_declared_fields_and_safe_scalar_types() {
        let valid = json!({"id": ROOT, "parent_id": null, "visible": true, "locked": false});
        let decoded: LayerRow = serde_json::from_value(valid.clone()).unwrap();
        assert_eq!(decoded.id, ROOT);
        assert_eq!(decoded.parent_id, None);
        assert!(decoded.visible);
        assert!(!decoded.locked);
        for field in ["visible", "locked"] {
            for bad in [
                json!(0),
                json!(1),
                json!("true"),
                Value::Null,
                json!([]),
                json!({}),
            ] {
                let mut input = valid.clone();
                input[field] = bad;
                assert!(serde_json::from_value::<LayerRow>(input).is_err());
            }
        }
        for field in ["id", "parent_id"] {
            for bad in [json!(1), json!(true), json!([]), json!({})] {
                let mut input = valid.clone();
                input[field] = bad;
                assert!(serde_json::from_value::<LayerRow>(input).is_err());
            }
        }
        for field in ["id", "visible", "locked"] {
            let mut input = valid.clone();
            input.as_object_mut().unwrap().remove(field);
            assert!(serde_json::from_value::<LayerRow>(input).is_err());
        }
        let mut input = valid.clone();
        input["id"] = Value::Null;
        assert!(serde_json::from_value::<LayerRow>(input).is_err());
        let mut input = valid;
        input["display_visible"] = json!(true);
        assert!(serde_json::from_value::<LayerRow>(input).is_err());
        assert!(serde_json::from_str::<LayerRow>(
            r#"{"id":"aaaaaaaa-0000-0000-0000-000000000001","parent_id":null,"visible":true,"visible":false,"locked":false}"#
        ).is_err());
    }

    fn named_row(
        id: &str,
        name: &str,
        parent: Option<&str>,
        visible: bool,
        locked: bool,
    ) -> NamedLayerRow {
        NamedLayerRow {
            id: id.into(),
            name: name.into(),
            parent_id: parent.map(str::to_owned),
            visible,
            locked,
        }
    }

    #[test]
    fn create_layer_allows_root_and_visible_unlocked_parent_and_enforces_sibling_uniqueness() {
        let rows = vec![
            named_row(ROOT, "Default", None, true, false),
            named_row(CHILD, "Details", Some(ROOT), true, false),
        ];
        let root_plan = validate_create_layer(rows, "Details", None).unwrap();
        assert_eq!(
            root_plan,
            json!({
                "allowed": true,
                "name": "Details",
                "parent_id": null,
                "visible": true,
                "locked": false,
                "inherited_visible": true,
                "inherited_locked": false,
                "depth": 0,
                "source": "document_layer_parent_chain",
            })
        );
        let child_plan = validate_create_layer(
            vec![
                named_row(ROOT, "Default", None, true, false),
                named_row(CHILD, "Details", Some(ROOT), true, false),
            ],
            "Sub",
            Some(&CHILD.to_ascii_uppercase()),
        )
        .unwrap();
        assert_eq!(child_plan["parent_id"], json!(CHILD));
        assert_eq!(child_plan["depth"], json!(2));
        // Duplicate sibling (case-insensitive) is refused under root and under parent.
        assert_eq!(
            validate_create_layer(
                vec![named_row(ROOT, "Default", None, true, false)],
                "default",
                None
            ),
            Err("duplicate_layer_name")
        );
        assert_eq!(
            validate_create_layer(
                vec![
                    named_row(ROOT, "Default", None, true, false),
                    named_row(CHILD, "Details", Some(ROOT), true, false),
                ],
                "DETAILS",
                Some(ROOT)
            ),
            Err("duplicate_layer_name")
        );
    }

    #[test]
    fn create_layer_never_bypasses_locked_or_hidden_parent_or_ancestor() {
        // Direct locked / hidden parent
        assert_eq!(
            validate_create_layer(
                vec![named_row(ROOT, "Locked", None, true, true)],
                "Child",
                Some(ROOT)
            ),
            Err("parent_layer_locked")
        );
        assert_eq!(
            validate_create_layer(
                vec![named_row(ROOT, "Hidden", None, false, false)],
                "Child",
                Some(ROOT)
            ),
            Err("parent_layer_hidden")
        );
        // Inherited locked / hidden ancestor
        assert_eq!(
            validate_create_layer(
                vec![
                    named_row(ROOT, "LockedRoot", None, true, true),
                    named_row(CHILD, "OpenChild", Some(ROOT), true, false),
                ],
                "Grandchild",
                Some(CHILD)
            ),
            Err("parent_layer_locked")
        );
        assert_eq!(
            validate_create_layer(
                vec![
                    named_row(ROOT, "HiddenRoot", None, false, false),
                    named_row(CHILD, "OpenChild", Some(ROOT), true, false),
                ],
                "Grandchild",
                Some(CHILD)
            ),
            Err("parent_layer_hidden")
        );
    }

    #[test]
    fn create_layer_rejects_bad_names_nil_parent_broken_chains_and_limits() {
        for bad_name in [
            "",
            "   ",
            " Lead",
            "Trail ",
            "A\nB",
            "A::B",
            &"x".repeat(97),
        ] {
            assert_eq!(
                validate_create_layer(vec![], bad_name, None),
                Err("invalid_layer_name"),
                "{bad_name:?}"
            );
        }
        assert_eq!(
            validate_create_layer(vec![], "Valid", Some(NIL_UUID)),
            Err("invalid_parent_id")
        );
        assert_eq!(
            validate_create_layer(vec![], "Valid", Some("not-a-uuid")),
            Err("invalid_parent_id")
        );
        assert_eq!(
            validate_create_layer(vec![], "Valid", Some(MISSING)),
            Err("parent_layer_not_found")
        );
        assert_eq!(
            validate_create_layer(
                vec![named_row(CHILD, "Orphan", Some(MISSING), true, false)],
                "Sub",
                Some(CHILD)
            ),
            Err("parent_chain_broken")
        );
        assert_eq!(
            validate_create_layer(
                vec![
                    named_row(ROOT, "A", Some(CHILD), true, false),
                    named_row(CHILD, "B", Some(ROOT), true, false),
                ],
                "Sub",
                Some(CHILD)
            ),
            Err("parent_cycle")
        );
        // Parent with 64 ancestors would make the new child have 65 ancestors.
        let deep: Vec<NamedLayerRow> = (1..=65)
            .map(|n| NamedLayerRow {
                id: numbered_id(n),
                name: format!("L{n}"),
                parent_id: (n > 1).then(|| numbered_id(n - 1)),
                visible: true,
                locked: false,
            })
            .collect();
        assert_eq!(
            validate_create_layer(deep, "TooDeep", Some(&numbered_id(65))),
            Err("layer_depth_limit")
        );
        // 512 existing layers cannot add one more.
        let full: Vec<NamedLayerRow> = (1..=512)
            .map(|n| named_row(&numbered_id(n), &format!("L{n}"), None, true, false))
            .collect();
        assert_eq!(
            validate_create_layer(full, "Overflow", None),
            Err("layer_limit_reached")
        );
    }

    fn valid_snapshot() -> Value {
        json!({
            "cplane": {
                "origin": [12, -3.5, 1e100],
                "xaxis": [2, 3, 4],
                "yaxis": [-7, 0, 1],
                "zaxis": [0, 0, 0]
            },
            "view": {
                "name": "\u{1f300}".repeat(256),
                "projection": "PERSP"
            },
            "command_phase": "\u{1f300}".repeat(64)
        })
    }

    #[test]
    fn workspace_snapshot_accepts_null_and_valid_bounded_shapes() {
        assert_eq!(validate_workspace_snapshot(&Value::Null), Ok(Value::Null));

        let base = valid_snapshot();
        for projection in ["PERSP", "ORTHO", "CAMERA"] {
            let mut candidate = base.clone();
            candidate["view"]["projection"] = json!(projection);
            let validated = validate_workspace_snapshot(&candidate).unwrap();
            assert_eq!(validated["view"]["projection"], projection);
            assert_eq!(validated["cplane"]["origin"][0], json!(12.0));
            assert_eq!(validated["cplane"]["origin"][1], json!(-3.5));
            assert_eq!(validated["cplane"]["origin"][2], json!(1e100));
            assert_eq!(validated["command_phase"], base["command_phase"]);
        }

        // All 8 nullable combinations and empty strings are accepted.
        for mask in 0..8 {
            let mut candidate = base.clone();
            for (idx, field) in ["cplane", "view", "command_phase"].iter().enumerate() {
                if (mask & (1 << idx)) != 0 {
                    candidate[*field] = Value::Null;
                }
            }
            let validated = validate_workspace_snapshot(&candidate).unwrap();
            for field in ["cplane", "view", "command_phase"] {
                if candidate[field].is_null() {
                    assert!(validated[field].is_null());
                } else {
                    assert!(!validated[field].is_null());
                }
            }
        }

        let empty = json!({
            "cplane": null,
            "view": {"name": "", "projection": "ORTHO"},
            "command_phase": ""
        });
        let validated = validate_workspace_snapshot(&empty).unwrap();
        assert_eq!(validated["view"]["name"], "");
        assert_eq!(validated["command_phase"], "");
    }

    #[test]
    fn workspace_snapshot_rejects_malformed_bounds_unknown_fields_and_nonfinite() {
        let base = valid_snapshot();
        for bad in [json!([]), json!({}), json!(false), json!("snap")] {
            assert_eq!(
                validate_workspace_snapshot(&bad),
                Err("invalid_workspace_snapshot")
            );
        }
        let mut with_extra = base.clone();
        with_extra["credentials"] = json!("private-secret");
        assert_eq!(
            validate_workspace_snapshot(&with_extra),
            Err("invalid_workspace_snapshot")
        );

        for field in ["cplane", "view", "command_phase"] {
            let mut missing = base.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert_eq!(
                validate_workspace_snapshot(&missing),
                Err("invalid_workspace_snapshot")
            );
        }

        for bad_cplane in [json!([]), json!(false), json!({})] {
            let mut cand = base.clone();
            cand["cplane"] = bad_cplane;
            assert_eq!(
                validate_workspace_snapshot(&cand),
                Err("invalid_workspace_cplane")
            );
        }
        let mut extra_cplane = base.clone();
        extra_cplane["cplane"]["credentials"] = json!("private-secret");
        assert_eq!(
            validate_workspace_snapshot(&extra_cplane),
            Err("invalid_workspace_cplane")
        );

        for axis in ["origin", "xaxis", "yaxis", "zaxis"] {
            let mut missing_axis = base.clone();
            missing_axis["cplane"].as_object_mut().unwrap().remove(axis);
            assert_eq!(
                validate_workspace_snapshot(&missing_axis),
                Err("invalid_workspace_cplane")
            );

            for bad_vec in [
                json!([]),
                json!([0, 0]),
                json!([0, 0, 0, 0]),
                json!("xyz"),
                Value::Null,
            ] {
                let mut cand = base.clone();
                cand["cplane"][axis] = bad_vec;
                assert_eq!(
                    validate_workspace_snapshot(&cand),
                    Err("invalid_workspace_cplane_vector")
                );
            }
            for bad_coord in [json!(true), json!(false), json!("1"), Value::Null] {
                let mut cand = base.clone();
                cand["cplane"][axis] = json!([bad_coord, 0, 0]);
                assert_eq!(
                    validate_workspace_snapshot(&cand),
                    Err("invalid_workspace_coordinate")
                );
            }
        }

        for bad_view in [json!([]), json!(false), json!({})] {
            let mut cand = base.clone();
            cand["view"] = bad_view;
            assert_eq!(
                validate_workspace_snapshot(&cand),
                Err("invalid_workspace_view")
            );
        }
        let mut extra_view = base.clone();
        extra_view["view"]["credentials"] = json!("private-secret");
        assert_eq!(
            validate_workspace_snapshot(&extra_view),
            Err("invalid_workspace_view")
        );
        for bad_name in [Value::Null, json!(1), json!([])] {
            let mut cand = base.clone();
            cand["view"]["name"] = bad_name;
            assert_eq!(
                validate_workspace_snapshot(&cand),
                Err("invalid_workspace_view")
            );
        }
        let mut too_long_name = base.clone();
        too_long_name["view"]["name"] = json!("v".repeat(257));
        assert_eq!(
            validate_workspace_snapshot(&too_long_name),
            Err("workspace_view_name_too_long")
        );

        for bad_proj in [
            Value::Null,
            json!(1),
            json!([]),
            json!("persp"),
            json!("UNKNOWN"),
        ] {
            let mut cand = base.clone();
            cand["view"]["projection"] = bad_proj;
            assert_eq!(
                validate_workspace_snapshot(&cand),
                Err("invalid_workspace_view_projection")
            );
        }

        for bad_phase in [json!(false), json!(1), json!([])] {
            let mut cand = base.clone();
            cand["command_phase"] = bad_phase;
            assert_eq!(
                validate_workspace_snapshot(&cand),
                Err("invalid_workspace_command_phase")
            );
        }
        let mut too_long_phase = base;
        too_long_phase["command_phase"] = json!("p".repeat(65));
        assert_eq!(
            validate_workspace_snapshot(&too_long_phase),
            Err("workspace_command_phase_too_long")
        );
    }

    #[test]
    fn update_layer_validates_names_sibling_uniqueness_and_current_layer_rules() {
        let rows = || {
            vec![
                named_row(ROOT, "Default", None, true, false),
                named_row(CHILD, "Details", Some(ROOT), true, false),
                named_row(SIBLING, "Dimensions", Some(ROOT), false, true),
                named_row(LEAF, "Details", None, true, false),
            ]
        };

        // Rename/recolor current root layer succeeds; sibling name under another parent ("Details" at root) is allowed to be reused only if unique at that parent.
        let plan = validate_update_layer(UpdateLayerInput {
            layers: rows(),
            current_layer_id: Some(ROOT),
            layer_id: &ROOT.to_ascii_uppercase(),
            name: Some("Model"),
            color: Some([20, 40, 60]),
            visible: None,
            locked: None,
            make_current: None,
        })
        .unwrap();
        assert_eq!(plan["layer_id"], ROOT);
        assert_eq!(plan["name"], "Model");
        assert_eq!(plan["color"], json!([20, 40, 60]));
        assert_eq!(plan["visible"], true);
        assert_eq!(plan["locked"], false);
        assert_eq!(plan["is_current"], true);

        // Renaming a layer to its own name (case-preserving or case-changing) is allowed.
        assert!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(ROOT),
                layer_id: CHILD,
                name: Some("details"),
                color: None,
                visible: None,
                locked: None,
                make_current: None,
            })
            .is_ok()
        );

        // Sibling uniqueness is enforced case-insensitively under the same parent.
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(ROOT),
                layer_id: SIBLING,
                name: Some("DETAILS"),
                color: None,
                visible: None,
                locked: None,
                make_current: None,
            }),
            Err("duplicate_layer_name")
        );
        // Same name as a non-sibling (under a different parent) is permitted.
        assert!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(ROOT),
                layer_id: ROOT,
                name: Some("Dimensions"),
                color: None,
                visible: None,
                locked: None,
                make_current: None,
            })
            .is_ok()
        );

        // Hiding or locking the current layer is refused.
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(ROOT),
                layer_id: ROOT,
                name: None,
                color: None,
                visible: Some(false),
                locked: None,
                make_current: None,
            }),
            Err("current_layer_cannot_be_hidden")
        );
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(ROOT),
                layer_id: ROOT,
                name: None,
                color: None,
                visible: None,
                locked: Some(true),
                make_current: None,
            }),
            Err("current_layer_cannot_be_locked")
        );

        // Making a hidden or locked layer current without unhiding/unlocking it is refused.
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(ROOT),
                layer_id: SIBLING,
                name: None,
                color: None,
                visible: None,
                locked: Some(false),
                make_current: Some(true),
            }),
            Err("current_layer_cannot_be_hidden")
        );
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(ROOT),
                layer_id: SIBLING,
                name: None,
                color: None,
                visible: Some(true),
                locked: None,
                make_current: Some(true),
            }),
            Err("current_layer_cannot_be_locked")
        );

        // Simultaneously unhiding + unlocking + making current succeeds.
        let unblocked = validate_update_layer(UpdateLayerInput {
            layers: rows(),
            current_layer_id: Some(ROOT),
            layer_id: SIBLING,
            name: None,
            color: None,
            visible: Some(true),
            locked: Some(false),
            make_current: Some(true),
        })
        .unwrap();
        assert_eq!(unblocked["visible"], true);
        assert_eq!(unblocked["locked"], false);
        assert_eq!(unblocked["is_current"], true);

        // Combining make_current: true with visible: false or locked: true is refused.
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(ROOT),
                layer_id: CHILD,
                name: None,
                color: None,
                visible: Some(false),
                locked: None,
                make_current: Some(true),
            }),
            Err("current_layer_cannot_be_hidden")
        );
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(ROOT),
                layer_id: CHILD,
                name: None,
                color: None,
                visible: None,
                locked: Some(true),
                make_current: Some(true),
            }),
            Err("current_layer_cannot_be_locked")
        );

        // Hiding/locking a parent of the current layer is refused via inherited check.
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(CHILD),
                layer_id: ROOT,
                name: None,
                color: None,
                visible: Some(false),
                locked: None,
                make_current: None,
            }),
            Err("current_layer_cannot_be_hidden")
        );
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(CHILD),
                layer_id: ROOT,
                name: None,
                color: None,
                visible: None,
                locked: Some(true),
                make_current: None,
            }),
            Err("current_layer_cannot_be_locked")
        );

        // Unknown layer_id, invalid UUID, bad names, and empty no-op are refused by name.
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(ROOT),
                layer_id: MISSING,
                name: Some("Valid"),
                color: None,
                visible: None,
                locked: None,
                make_current: None,
            }),
            Err("layer_not_found")
        );
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(ROOT),
                layer_id: NIL_UUID,
                name: Some("Valid"),
                color: None,
                visible: None,
                locked: None,
                make_current: None,
            }),
            Err("invalid_layer_id")
        );
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(ROOT),
                layer_id: CHILD,
                name: None,
                color: None,
                visible: None,
                locked: None,
                make_current: None,
            }),
            Err("empty_layer_update")
        );
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: Some(ROOT),
                layer_id: CHILD,
                name: Some("A::B"),
                color: None,
                visible: None,
                locked: None,
                make_current: None,
            }),
            Err("invalid_layer_name")
        );
        // A missing current_layer_id cannot bypass current-layer protection.
        assert_eq!(
            validate_update_layer(UpdateLayerInput {
                layers: rows(),
                current_layer_id: None,
                layer_id: ROOT,
                name: None,
                color: None,
                visible: Some(false),
                locked: None,
                make_current: None,
            }),
            Err("current_layer_not_found")
        );
    }
}
