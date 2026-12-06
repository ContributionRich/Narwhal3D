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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub requested_id: String,
    pub object_id: Option<String>,
    pub locked: bool,
    pub layer_id: Option<String>,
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
    let layer_json=serde_json::to_value(&layers.iter().map(|l|json!({"id":l.id,"parent_id":l.parent_id,"visible":l.visible,"locked":l.locked})).collect::<Vec<_>>()).map_err(|_|"invalid_layers")?;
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
pub fn verify_members(expected: Vec<String>, actual: Vec<String>) -> Result<Value, &'static str> {
    if expected.len() > 64 || actual.len() > 64 {
        return Err("modeling_group_unverified");
    }
    let want: BTreeSet<_> = expected.iter().map(|s| s.to_ascii_lowercase()).collect();
    let got: BTreeSet<_> = actual.iter().map(|s| s.to_ascii_lowercase()).collect();
    if want.len() != expected.len() || got.len() != actual.len() || want != got {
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
}
