//! Stable-identity group table snapshot/restore plan for Undo (delegating core
//! ID/index mapping, sparse slots, and bounds to `narwhal_document_mirror::group_restore`).
//! SDK access stays in the host; this owns the JSON wire schema for `narwhal_history_json`.
use narwhal_document_mirror::group_restore as mirror_group_restore;
use serde::Deserialize;
use serde_json::{Value, json};
#[cfg(test)]
pub const MAX_SLOTS: usize = mirror_group_restore::MAX_SLOTS;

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

pub fn plan(
    current: Vec<Row>,
    target: Vec<Row>,
    members: Vec<Vec<i64>>,
) -> Result<Value, &'static str> {
    let to_slot = |rows: Vec<Row>| -> Vec<mirror_group_restore::GroupSlotRow> {
        rows.into_iter()
            .map(|r| mirror_group_restore::GroupSlotRow {
                id: r.id,
                name: r.name,
                index: r.index,
            })
            .collect()
    };
    let current_rows = to_slot(current);
    let target_rows = to_slot(target);
    let planned = mirror_group_restore::plan(&current_rows, &target_rows, &members)?;
    let slots: Vec<Value> = planned
        .slots
        .into_iter()
        .map(|s| json!({"Id": s.id, "Name": s.name, "Index": s.index}))
        .collect();
    Ok(json!({
        "slots": slots,
        "holes": planned.holes,
        "members": planned.members,
    }))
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
