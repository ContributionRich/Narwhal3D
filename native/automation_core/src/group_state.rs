//! Bounded stable-identity group snapshot/restore policy. SDK access stays in the host.
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
pub const MAX_SLOTS: usize = 10_000;
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    #[serde(rename = "Id")]
    pub id: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Index")]
    pub index: usize,
}
fn index(rows: &[Row]) -> Result<BTreeMap<usize, &Row>, &'static str> {
    if rows.len() > 1024 {
        return Err("group_table_limit");
    }
    let mut ids = BTreeSet::new();
    let mut slots = BTreeMap::new();
    for row in rows {
        if row.index >= MAX_SLOTS {
            return Err("scan_limit");
        }
        if !crate::catalog::uuid(&row.id)
            || row
                .id
                .eq_ignore_ascii_case("00000000-0000-0000-0000-000000000000")
        {
            return Err("invalid_group_id");
        }
        if !ids.insert(row.id.to_ascii_lowercase()) {
            return Err("duplicate_group_id");
        }
        if slots.insert(row.index, row).is_some() {
            return Err("invalid_group_index");
        }
    }
    Ok(slots)
}
pub fn plan(
    current: Vec<Row>,
    target: Vec<Row>,
    members: Vec<Vec<i64>>,
) -> Result<Value, &'static str> {
    let old = index(&current)?;
    let new = index(&target)?;
    if members.len() > 100_000 || members.iter().any(|m| m.len() > MAX_SLOTS) {
        return Err("scan_limit");
    }
    let by_id: BTreeMap<_, _> = new
        .values()
        .map(|r| (r.id.to_ascii_lowercase(), r.index))
        .collect();
    let mut mapped = Vec::new();
    for groups in members {
        let mut out = BTreeSet::new();
        for slot in groups {
            let row = old
                .get(&usize::try_from(slot).map_err(|_| "invalid_group_index")?)
                .ok_or("dangling_group_membership")?;
            if let Some(slot) = by_id.get(&row.id.to_ascii_lowercase()) {
                out.insert(*slot);
            }
        }
        mapped.push(out.into_iter().collect::<Vec<_>>());
    }
    let mut used: BTreeSet<_> = new.values().map(|r| r.id.to_ascii_lowercase()).collect();
    let mut slots = Vec::new();
    let mut holes = Vec::new();
    for i in 0..new.keys().next_back().map_or(0, |i| i + 1) {
        if let Some(row) = new.get(&i) {
            slots.push(json!({"Id":row.id,"Name":row.name,"Index":i}));
        } else {
            let mut n = i as u64 + 1;
            let id = loop {
                let id = format!("ffffffff-ffff-ffff-ffff-{n:012x}");
                if used.insert(id.clone()) {
                    break id;
                }
                n += 1;
            };
            holes.push(id.clone());
            slots.push(json!({"Id":id,"Name":format!("__undo_slot_{i}"),"Index":i}));
        }
    }
    Ok(json!({"slots":slots,"holes":holes,"members":mapped}))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn row(index: usize, n: u64) -> Row {
        Row {
            id: format!("00000000-0000-0000-0000-{n:012x}"),
            name: format!("G{n}"),
            index,
        }
    }
    #[test]
    fn stable_ids_not_positions_preserve_sparse_members() {
        let p = plan(
            vec![row(1, 1), row(3, 2)],
            vec![row(2, 1), row(4, 2)],
            vec![vec![1, 3]],
        )
        .unwrap();
        assert_eq!(p["members"], json!([[2, 4]]));
        assert_eq!(p["slots"].as_array().unwrap().len(), 5);
        assert_eq!(p["holes"].as_array().unwrap().len(), 3);
    }
    #[test]
    fn duplicate_nil_dangling_and_scan_refused() {
        assert_eq!(
            plan(vec![], vec![row(0, 0)], vec![]),
            Err("invalid_group_id")
        );
        assert_eq!(
            plan(vec![], vec![row(0, 1), row(1, 1)], vec![]),
            Err("duplicate_group_id")
        );
        assert_eq!(
            plan(vec![row(1, 1)], vec![], vec![vec![0]]),
            Err("dangling_group_membership")
        );
        assert_eq!(
            plan(vec![], vec![row(MAX_SLOTS, 1)], vec![]),
            Err("scan_limit")
        );
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub requested_id: String,
    pub object_id: Option<String>,
    pub locked: bool,
    pub layer_id: Option<String>,
}
fn check_member_layers(
    layers: &[crate::workspace::LayerRow],
    targets: &[String],
) -> Result<(), &'static str> {
    let layer_json = serde_json::to_value(
        layers
            .iter()
            .map(|l| json!({"id":l.id,"parent_id":l.parent_id,"visible":l.visible,"locked":l.locked}))
            .collect::<Vec<_>>(),
    )
    .map_err(|_| "invalid_layers")?;
    for chunk in targets.chunks(32) {
        let flags = crate::workspace::layer_flags(
            serde_json::from_value(layer_json.clone()).map_err(|_| "invalid_layers")?,
            chunk.to_vec(),
        )?;
        for id in chunk {
            if flags[id]["available"] != true || flags[id]["locked"] != false {
                return Err("group_member_unavailable");
            }
        }
    }
    Ok(())
}

pub fn creation(
    groups: Vec<Row>,
    objects: Vec<Member>,
    layers: Vec<crate::workspace::LayerRow>,
    name: Option<String>,
    new_id: String,
) -> Result<Value, &'static str> {
    index(&groups)?;
    if groups.len() >= 1024 {
        return Err("group_table_limit");
    }
    if !crate::catalog::uuid(&new_id)
        || new_id.eq_ignore_ascii_case("00000000-0000-0000-0000-000000000000")
        || groups.iter().any(|g| g.id.eq_ignore_ascii_case(&new_id))
    {
        return Err("invalid_group_id");
    }
    if !(1..=64).contains(&objects.len()) {
        return Err("invalid_group_members");
    }
    let mut seen = BTreeSet::new();
    let mut targets = Vec::new();
    let mut ids = Vec::new();
    for obj in &objects {
        let id = obj.requested_id.to_ascii_lowercase();
        if !crate::catalog::uuid(&id) || id == "00000000-0000-0000-0000-000000000000" {
            return Err("invalid_group_members");
        }
        if !seen.insert(id.clone()) {
            return Err("duplicate_group_member");
        }
        if obj
            .object_id
            .as_ref()
            .is_none_or(|actual| !actual.eq_ignore_ascii_case(&id))
        {
            return Err("object_not_found");
        }
        if obj.locked {
            return Err("group_member_unavailable");
        }
        targets.push(obj.layer_id.clone().ok_or("group_member_unavailable")?);
        ids.push(id);
    }
    // layer_flags owns inherited lock/broken-chain semantics; each target batch is bounded.
    check_member_layers(&layers, &targets)?;
    let names: BTreeSet<_> = groups
        .iter()
        .map(|g| crate::group_casefold::fold(&g.name))
        .collect();
    let name = if let Some(name) = name {
        if name.is_empty()
            || name.trim() != name
            || name.len() > 96
            || name.chars().any(char::is_control)
        {
            return Err("invalid_group_name");
        }
        if names.contains(&crate::group_casefold::fold(&name)) {
            return Err("group_name_collision");
        }
        name
    } else {
        (0..=1024)
            .map(|i| format!("Group{i}"))
            .find(|name| !names.contains(&crate::group_casefold::fold(name)))
            .ok_or("group_table_limit")?
    };
    Ok(json!({"name":name,"group_id":new_id.to_ascii_lowercase(),"member_ids":ids}))
}

fn find_group_row<'a>(groups: &'a [Row], group_id: &str) -> Result<&'a Row, &'static str> {
    index(groups)?;
    if !crate::catalog::uuid(group_id)
        || group_id.eq_ignore_ascii_case("00000000-0000-0000-0000-000000000000")
    {
        return Err("invalid_group_id");
    }
    groups
        .iter()
        .find(|row| row.id.eq_ignore_ascii_case(group_id))
        .ok_or("group_not_found")
}

fn is_valid_non_nil_uuid(id: &str) -> bool {
    crate::catalog::uuid(id) && !id.eq_ignore_ascii_case("00000000-0000-0000-0000-000000000000")
}

fn collect_current_members(
    current_members: &[Member],
) -> Result<(Vec<String>, BTreeSet<String>), &'static str> {
    if current_members.len() > crate::modeling::MAX_GROUP_MEMBERS {
        return Err("group_member_limit");
    }
    let mut ids = Vec::with_capacity(current_members.len());
    let mut set = BTreeSet::new();
    for member in current_members {
        let id = member.requested_id.to_ascii_lowercase();
        if !is_valid_non_nil_uuid(&id)
            || member
                .object_id
                .as_ref()
                .is_none_or(|actual| !actual.eq_ignore_ascii_case(&id))
        {
            return Err("object_not_found");
        }
        if !set.insert(id.clone()) {
            return Err("duplicate_group_member");
        }
        ids.push(id);
    }
    Ok((ids, set))
}

/// Validate and plan an `update_group` operation against the live group table,
/// current memberships, candidate add/remove objects, and layer hierarchy.
///
/// MEASURED (`RemoveFromGroupCmd` / `UngroupCmd` in `narwhal3d/commands.py`):
/// removing the last member detaches the object's group-index reference and
/// preserves the empty group-table row (matching `RemoveFromGroupCmd` and
/// avoiding `File3dmGroupTable.Delete` index-shift corruption until `Purge Groups`).
pub fn plan_update(
    groups: Vec<Row>,
    group_id: String,
    current_members: Vec<Member>,
    add_objects: Vec<Member>,
    remove_objects: Vec<Member>,
    layers: Vec<crate::workspace::LayerRow>,
) -> Result<Value, &'static str> {
    let target_row = find_group_row(&groups, &group_id)?;
    if add_objects.is_empty() && remove_objects.is_empty() {
        return Err("empty_group_update");
    }
    if add_objects.len() > crate::modeling::MAX_GROUP_MEMBERS
        || remove_objects.len() > crate::modeling::MAX_GROUP_MEMBERS
    {
        return Err("invalid_modeling_step");
    }
    let (current_ids, current_set) = collect_current_members(&current_members)?;

    let mut seen_add = BTreeSet::new();
    let mut add_ids = Vec::with_capacity(add_objects.len());
    let mut layer_targets = Vec::new();
    for obj in &add_objects {
        let id = obj.requested_id.to_ascii_lowercase();
        if !is_valid_non_nil_uuid(&id) {
            return Err("invalid_object_id");
        }
        if !seen_add.insert(id.clone()) {
            return Err("duplicate_group_member");
        }
        if obj
            .object_id
            .as_ref()
            .is_none_or(|actual| !actual.eq_ignore_ascii_case(&id))
        {
            return Err("object_not_found");
        }
        if current_set.contains(&id) {
            return Err("already_group_member");
        }
        if obj.locked {
            return Err("group_member_unavailable");
        }
        layer_targets.push(obj.layer_id.clone().ok_or("group_member_unavailable")?);
        add_ids.push(id);
    }

    let mut seen_remove = BTreeSet::new();
    let mut remove_ids = Vec::with_capacity(remove_objects.len());
    for obj in &remove_objects {
        let id = obj.requested_id.to_ascii_lowercase();
        if !is_valid_non_nil_uuid(&id) {
            return Err("invalid_object_id");
        }
        if !seen_remove.insert(id.clone()) {
            return Err("duplicate_group_member");
        }
        if seen_add.contains(&id) {
            return Err("conflicting_group_member");
        }
        if obj
            .object_id
            .as_ref()
            .is_none_or(|actual| !actual.eq_ignore_ascii_case(&id))
        {
            return Err("object_not_found");
        }
        if !current_set.contains(&id) {
            return Err("not_group_member");
        }
        if obj.locked {
            return Err("group_member_unavailable");
        }
        layer_targets.push(obj.layer_id.clone().ok_or("group_member_unavailable")?);
        remove_ids.push(id);
    }

    if !layer_targets.is_empty() {
        check_member_layers(&layers, &layer_targets)?;
    }

    let mut expected_member_ids: Vec<String> = current_ids
        .into_iter()
        .filter(|id| !seen_remove.contains(id))
        .collect();
    expected_member_ids.extend(add_ids.iter().cloned());
    if !add_ids.is_empty() && expected_member_ids.len() > crate::modeling::MAX_GROUP_MEMBERS {
        return Err("group_member_limit");
    }

    Ok(json!({
        "group_id": target_row.id.to_ascii_lowercase(),
        "group_index": target_row.index,
        "name": target_row.name,
        "add_ids": add_ids,
        "remove_ids": remove_ids,
        "expected_member_ids": expected_member_ids,
    }))
}

/// Validate and plan an `ungroup` operation against the live group table,
/// current memberships, and layer hierarchy.
///
/// MEASURED (`UngroupCmd` in `narwhal3d/commands.py`): `Ungroup` detaches all
/// members from the target group and deliberately preserves the empty group-table
/// row until `Purge Groups`, avoiding `File3dmGroupTable.Delete` index-shift
/// hazards and preserving stable `group_id` identities.
pub fn plan_ungroup(
    groups: Vec<Row>,
    group_id: String,
    current_members: Vec<Member>,
    layers: Vec<crate::workspace::LayerRow>,
) -> Result<Value, &'static str> {
    let target_row = find_group_row(&groups, &group_id)?;
    if current_members.is_empty() {
        return Err("group_empty");
    }
    let (remove_ids, _) = collect_current_members(&current_members)?;
    let mut layer_targets = Vec::with_capacity(current_members.len());
    for obj in &current_members {
        if obj.locked {
            return Err("group_member_unavailable");
        }
        layer_targets.push(obj.layer_id.clone().ok_or("group_member_unavailable")?);
    }
    check_member_layers(&layers, &layer_targets)?;

    Ok(json!({
        "group_id": target_row.id.to_ascii_lowercase(),
        "group_index": target_row.index,
        "name": target_row.name,
        "remove_ids": remove_ids,
    }))
}

pub fn verify_members(expected: Vec<String>, actual: Vec<String>) -> Result<Value, &'static str> {
    if expected.len() > crate::modeling::MAX_GROUP_MEMBERS
        || actual.len() > crate::modeling::MAX_GROUP_MEMBERS
    {
        return Err("modeling_group_unverified");
    }
    let mut want = BTreeSet::new();
    for s in &expected {
        let low = s.to_ascii_lowercase();
        if !is_valid_non_nil_uuid(&low) || !want.insert(low) {
            return Err("modeling_group_unverified");
        }
    }
    let mut got = BTreeSet::new();
    for s in &actual {
        let low = s.to_ascii_lowercase();
        if !is_valid_non_nil_uuid(&low) || !got.insert(low) {
            return Err("modeling_group_unverified");
        }
    }
    if want != got {
        return Err("modeling_group_unverified");
    }
    Ok(json!({"member_ids":expected.iter().map(|s|s.to_ascii_lowercase()).collect::<Vec<_>>()}))
}

#[cfg(test)]
mod creation_tests {
    use super::*;
    fn uid(n: u64) -> String {
        format!("00000000-0000-0000-0000-{n:012x}")
    }
    fn row(index: usize, n: u64, name: &str) -> Row {
        Row {
            id: uid(n),
            index,
            name: name.into(),
        }
    }
    fn member(locked: bool) -> Member {
        Member {
            requested_id: uid(10),
            object_id: Some(uid(10)),
            locked,
            layer_id: Some(uid(20)),
        }
    }
    fn layers(locked: bool) -> Vec<crate::workspace::LayerRow> {
        vec![
            crate::workspace::LayerRow {
                id: uid(20),
                parent_id: Some(uid(21)),
                visible: true,
                locked: false,
            },
            crate::workspace::LayerRow {
                id: uid(21),
                parent_id: None,
                visible: true,
                locked,
            },
        ]
    }
    #[test]
    fn creation_full_unicode_collision_and_auto_name() {
        assert_eq!(
            creation(
                vec![row(3, 1, "Straße")],
                vec![member(false)],
                layers(false),
                Some("STRASSE".into()),
                uid(30)
            ),
            Err("group_name_collision")
        );
        let p = creation(
            vec![row(3, 1, "GROUP0")],
            vec![member(false)],
            layers(false),
            None,
            uid(30),
        )
        .unwrap();
        assert_eq!(p["name"], "Group1");
        assert_eq!(p["member_ids"], json!([uid(10)]));
    }
    #[test]
    fn inherited_locks_missing_objects_duplicates_and_identity_refused() {
        assert_eq!(
            creation(vec![], vec![member(false)], layers(true), None, uid(30)),
            Err("group_member_unavailable")
        );
        assert_eq!(
            creation(vec![], vec![member(true)], layers(false), None, uid(30)),
            Err("group_member_unavailable")
        );
        let mut missing = member(false);
        missing.object_id = None;
        assert_eq!(
            creation(vec![], vec![missing], layers(false), None, uid(30)),
            Err("object_not_found")
        );
        assert_eq!(
            creation(
                vec![],
                vec![member(false), member(false)],
                layers(false),
                None,
                uid(30)
            ),
            Err("duplicate_group_member")
        );
        assert_eq!(
            creation(
                vec![row(3, 30, "A")],
                vec![member(false)],
                layers(false),
                None,
                uid(30)
            ),
            Err("invalid_group_id")
        );
    }
    #[test]
    fn creation_capacity_and_members_are_literal_bounds() {
        assert_eq!(
            creation(
                (0..1024).map(|i| row(i, i as u64 + 1, "A")).collect(),
                vec![member(false)],
                layers(false),
                None,
                uid(2000)
            ),
            Err("group_table_limit")
        );
        assert_eq!(
            creation(vec![], vec![], layers(false), None, uid(30)),
            Err("invalid_group_members")
        );
        assert_eq!(
            verify_members(vec![uid(1)], vec![uid(2)]),
            Err("modeling_group_unverified")
        );
        assert_eq!(
            verify_members(vec![uid(1)], vec![uid(1), uid(1)]),
            Err("modeling_group_unverified")
        );
    }

    #[test]
    fn update_and_ungroup_plans_enforce_refusals_and_last_member_retention() {
        let g1 = row(0, 100, "Hull");
        let m1 = Member {
            requested_id: uid(10),
            object_id: Some(uid(10)),
            locked: false,
            layer_id: Some(uid(20)),
        };
        let m2 = Member {
            requested_id: uid(11),
            object_id: Some(uid(11)),
            locked: false,
            layer_id: Some(uid(20)),
        };
        let m3 = Member {
            requested_id: uid(12),
            object_id: Some(uid(12)),
            locked: false,
            layer_id: Some(uid(20)),
        };

        // Unknown group refused.
        assert_eq!(
            plan_update(
                vec![g1.clone()],
                uid(999),
                vec![m1.clone()],
                vec![m2.clone()],
                vec![],
                layers(false),
            ),
            Err("group_not_found")
        );
        assert_eq!(
            plan_ungroup(vec![g1.clone()], uid(999), vec![m1.clone()], layers(false)),
            Err("group_not_found")
        );

        // Empty update refused.
        assert_eq!(
            plan_update(
                vec![g1.clone()],
                uid(100),
                vec![m1.clone()],
                vec![],
                vec![],
                layers(false),
            ),
            Err("empty_group_update")
        );

        // Non-member removal refused.
        assert_eq!(
            plan_update(
                vec![g1.clone()],
                uid(100),
                vec![m1.clone()],
                vec![],
                vec![m2.clone()],
                layers(false),
            ),
            Err("not_group_member")
        );

        // Already a member refused.
        assert_eq!(
            plan_update(
                vec![g1.clone()],
                uid(100),
                vec![m1.clone()],
                vec![m1.clone()],
                vec![],
                layers(false),
            ),
            Err("already_group_member")
        );

        // Same UUID in add and remove refused.
        assert_eq!(
            plan_update(
                vec![g1.clone()],
                uid(100),
                vec![m1.clone()],
                vec![m2.clone()],
                vec![m2.clone()],
                layers(false),
            ),
            Err("conflicting_group_member")
        );

        // Duplicate UUID within add or remove refused.
        assert_eq!(
            plan_update(
                vec![g1.clone()],
                uid(100),
                vec![m1.clone()],
                vec![m2.clone(), m2.clone()],
                vec![],
                layers(false),
            ),
            Err("duplicate_group_member")
        );

        // Locked object or locked parent layer refused.
        assert_eq!(
            plan_update(
                vec![g1.clone()],
                uid(100),
                vec![m1.clone()],
                vec![member(true)],
                vec![],
                layers(false),
            ),
            Err("already_group_member")
        );
        assert_eq!(
            plan_update(
                vec![g1.clone()],
                uid(100),
                vec![m1.clone()],
                vec![m2.clone()],
                vec![],
                layers(true),
            ),
            Err("group_member_unavailable")
        );

        // Valid combined add + remove computes deterministic expected_member_ids.
        let updated = plan_update(
            vec![g1.clone()],
            uid(100).to_ascii_uppercase(),
            vec![m1.clone(), m2.clone()],
            vec![m3.clone()],
            vec![m1.clone()],
            layers(false),
        )
        .unwrap();
        assert_eq!(updated["group_id"], uid(100));
        assert_eq!(updated["group_index"], 0);
        assert_eq!(updated["add_ids"], json!([uid(12)]));
        assert_eq!(updated["remove_ids"], json!([uid(10)]));
        assert_eq!(updated["expected_member_ids"], json!([uid(11), uid(12)]));

        // Removing the last member yields expected_member_ids == [] (group retained empty).
        let emptied = plan_update(
            vec![g1.clone()],
            uid(100),
            vec![m1.clone()],
            vec![],
            vec![m1.clone()],
            layers(false),
        )
        .unwrap();
        assert_eq!(emptied["expected_member_ids"], json!([]));

        // Ungroup empty group refused; non-empty group returns all remove_ids.
        assert_eq!(
            plan_ungroup(vec![g1.clone()], uid(100), vec![], layers(false)),
            Err("group_empty")
        );
        let ungrouped = plan_ungroup(vec![g1], uid(100), vec![m1, m2], layers(false)).unwrap();
        assert_eq!(ungrouped["group_id"], uid(100));
        assert_eq!(ungrouped["remove_ids"], json!([uid(10), uid(11)]));
    }
}
