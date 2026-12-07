//! Stable-identity group table snapshot/restore plan for Undo (moved from the optional
//! automation workflow library so one Undo history never depends on the AI library).
//! SDK access stays in the host; this owns ID/index mapping, sparse slots and bounds.
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
pub const MAX_SLOTS: usize = 10_000;

/// True when the request names this stateless operation (decided before strict parsing,
/// so a malformed plan reports its own error rather than a history-op error).
pub(crate) fn is_plan_request(text: &str) -> bool {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| {
            v.get("op")
                .and_then(Value::as_str)
                .map(|op| op == "group_restore_plan")
        })
        .unwrap_or(false)
}

/// `{"op":"group_restore_plan","current":[..],"target":[..],"members":[[..]]}`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanRequest {
    #[allow(dead_code)] // dispatched by `is_plan_request`; kept so the schema stays closed
    pub op: String,
    pub current: Vec<Row>,
    pub target: Vec<Row>,
    pub members: Vec<Vec<i64>>,
}

fn uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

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
        if !uuid(&row.id)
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

    #[test]
    fn history_json_serves_the_plan_statelessly() {
        let registry = std::sync::Mutex::new(crate::history::Registry::default());
        let ok = crate::dispatch_history(
            br#"{"op":"group_restore_plan","current":[{"Id":"00000000-0000-0000-0000-000000000001","Name":"A","Index":1}],"target":[{"Id":"00000000-0000-0000-0000-000000000001","Name":"A","Index":0}],"members":[[1]]}"#,
            &registry,
        );
        let reply: Value = serde_json::from_slice(&ok).unwrap();
        assert_eq!(reply["status"], "ok", "{reply}");
        assert_eq!(reply["info"], Value::Null);
        assert_eq!(reply["result"]["members"], json!([[0]]));
        let bad = crate::dispatch_history(
            br#"{"op":"group_restore_plan","current":[],"target":[]}"#,
            &registry,
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&bad).unwrap()["status"],
            "error"
        );
        let dangling = crate::dispatch_history(
            br#"{"op":"group_restore_plan","current":[],"target":[],"members":[[0]]}"#,
            &registry,
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&dangling).unwrap()["code"],
            "dangling_group_membership"
        );
    }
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
