// SPDX-License-Identifier: GPL-3.0-or-later
//! OURS: bounded, read-only group discovery with stable UUID identities.
//!
//! Group identity (`group_id`) is defined separately from mutable table index
//! (`index`) and mutable, untrusted Unicode text (`name`). Missing objects are
//! counted explicitly without fabricating UUIDs or failing discovery.
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_SCAN: usize = 10_000;
pub const MAX_PAGE: usize = 32;
pub const MAX_NAME: usize = 256;
pub const MAX_GROUP_MEMBERS: usize = 64;
/// Stay below `Conversation::results`'s 16,384-byte `tool_result_budget`
/// (with `ToolResult` wrapper overhead) as well as the 48 KiB MCP context cap.
pub const MAX_CONTEXT_BYTES: usize = 14 * 1024;
pub const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";
pub const IDENTITY_SCOPE: &str = "stable_uuid_not_name_or_index";

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupTableRow {
    pub index: usize,
    pub id: String,
    pub name: Option<String>,
    #[serde(default)]
    pub omitted_member_count: usize,
    #[serde(default)]
    pub missing_member_count: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectGroupRow {
    pub object_id: Option<String>,
    pub group_indices: Vec<i64>,
    #[serde(default)]
    pub missing: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupTableInput {
    pub offset: usize,
    pub limit: usize,
    pub total_count: usize,
    pub total_objects: usize,
    pub groups: Vec<GroupTableRow>,
    pub objects: Vec<ObjectGroupRow>,
}

/// Exact ASCII-escaped compact JSON byte length (matching Python
/// `json.dumps(..., ensure_ascii=True, separators=(",", ":"))`).
pub fn ascii_escaped_json_len(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(num) => num.to_string().len(),
        Value::String(text) => ascii_escaped_str_len(text),
        Value::Array(items) => {
            let content: usize = items.iter().map(ascii_escaped_json_len).sum();
            2 + content + items.len().saturating_sub(1)
        }
        Value::Object(map) => {
            let content: usize = map
                .iter()
                .map(|(key, val)| ascii_escaped_str_len(key) + 1 + ascii_escaped_json_len(val))
                .sum();
            2 + content + map.len().saturating_sub(1)
        }
    }
}

fn ascii_escaped_str_len(text: &str) -> usize {
    let mut len = 2; // surrounding double quotes
    for ch in text.chars() {
        let code = ch as u32;
        len += match ch {
            '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
            _ if code < 0x20 => 6,
            _ if code < 0x80 => 1,
            _ if code <= 0xFFFF => 6,
            _ => 12,
        };
    }
    len
}

pub fn bounded_name(name: Option<&str>) -> String {
    name.unwrap_or("").chars().take(MAX_NAME).collect()
}

fn is_nil_uuid(id: &str) -> bool {
    id.eq_ignore_ascii_case(NIL_UUID)
}

#[derive(Default)]
struct MemberBucket {
    ids: Vec<String>,
    seen: BTreeSet<String>,
    count: usize,
    missing: usize,
}

/// Build one bounded, paginated group discovery response from host-supplied
/// table rows and object memberships.
pub fn discover_groups(input: GroupTableInput) -> Result<Value, &'static str> {
    discover_groups_slice(input, false)
}

/// Probe an extracted prefix using the same envelope and policy as a full page.
/// No cursor is consumed: the host must stop at the first rejected candidate.
pub fn discover_groups_prefix(input: GroupTableInput) -> Result<Value, &'static str> {
    discover_groups_slice(input, true)
}

fn discover_groups_slice(input: GroupTableInput, prefix: bool) -> Result<Value, &'static str> {
    if input.offset > MAX_SCAN || !(1..=MAX_PAGE).contains(&input.limit) {
        return Err("invalid_arguments");
    }
    let expected_end = input
        .total_count
        .min(input.offset.saturating_add(input.limit));
    let expected_len = expected_end.saturating_sub(input.offset);
    if input.groups.len() > expected_len
        || (!prefix && input.groups.len() != expected_len)
        || (expected_len > 0 && input.groups.is_empty())
    {
        return Err("invalid_group_slice");
    }
    if expected_len > 0 && (input.total_objects > MAX_SCAN || input.objects.len() > MAX_SCAN) {
        return Err("scan_limit");
    }
    if expected_len == 0 && input.objects.len() > MAX_SCAN {
        return Err("scan_limit");
    }

    let mut seen_group_ids = BTreeSet::new();
    let mut index_to_slot = BTreeMap::new();
    let mut group_ids = Vec::with_capacity(expected_len);
    for (pos, row) in input.groups.iter().enumerate() {
        let Ok(gi) = i64::try_from(row.index) else {
            return Err("invalid_group_index");
        };
        if index_to_slot.insert(gi, pos).is_some() {
            return Err("invalid_group_index");
        }
        if !crate::catalog::uuid(&row.id) || is_nil_uuid(&row.id) {
            return Err("invalid_group_id");
        }
        let normalized = row.id.to_ascii_lowercase();
        if !seen_group_ids.insert(normalized.clone()) {
            return Err("duplicate_group_id");
        }
        group_ids.push(normalized);
    }

    let mut buckets: Vec<MemberBucket> = (0..input.groups.len())
        .map(|_| MemberBucket::default())
        .collect();
    if expected_len > 0 {
        for obj in &input.objects {
            let mut matched_slots = BTreeSet::new();
            for &raw_gi in &obj.group_indices {
                if let Some(&slot) = index_to_slot.get(&raw_gi) {
                    matched_slots.insert(slot);
                }
            }
            if matched_slots.is_empty() {
                continue;
            }
            let missing_id = obj.missing
                || obj
                    .object_id
                    .as_deref()
                    .is_none_or(|id| id.is_empty() || is_nil_uuid(id));
            if missing_id {
                for slot in matched_slots {
                    buckets[slot].missing += 1;
                }
                continue;
            }
            let raw_id = obj.object_id.as_deref().unwrap();
            if !crate::catalog::uuid(raw_id) {
                return Err("invalid_object_id");
            }
            let oid = raw_id.to_ascii_lowercase();
            for slot in matched_slots {
                let bucket = &mut buckets[slot];
                if bucket.seen.insert(oid.clone()) {
                    bucket.count += 1;
                    if bucket.ids.len() < MAX_GROUP_MEMBERS {
                        bucket.ids.push(oid.clone());
                    }
                }
            }
        }
    }

    let mut result = json!({
        "groups": [],
        "offset": input.offset,
        "limit": input.limit,
        "total_count": input.total_count,
        "next_offset": MAX_SCAN,
        "truncated": false,
        "truncation_reason": "offset_limit",
        "provenance": {
            "source": "NarwhalModel.file.Groups",
            "access": "indexed",
            "consistency": "live_not_snapshot",
            "geometry_measured": false,
        }
    });
    let mut size = ascii_escaped_json_len(&result);
    let mut byte_limited = false;
    let mut entries = Vec::with_capacity(expected_len);

    for ((row, group_id), bucket) in input.groups.iter().zip(group_ids).zip(buckets) {
        let member_count = bucket.count.saturating_add(row.omitted_member_count);
        let missing_member_count = bucket.missing.saturating_add(row.missing_member_count);
        let entry = json!({
            "group_id": group_id,
            "index": row.index,
            "name": bounded_name(row.name.as_deref()),
            "identity_scope": IDENTITY_SCOPE,
            "member_count": member_count,
            "member_object_ids": bucket.ids,
            "members_truncated": member_count > MAX_GROUP_MEMBERS,
            "missing_member_count": missing_member_count,
        });
        let cost = ascii_escaped_json_len(&entry) + usize::from(!entries.is_empty());
        if size + cost > MAX_CONTEXT_BYTES {
            byte_limited = true;
            break;
        }
        entries.push(entry);
        size += cost;
    }

    let end = input.offset + entries.len();
    let more = end < input.total_count;
    let next_offset = (more && end <= MAX_SCAN).then_some(end);
    let truncation_reason = if more && end > MAX_SCAN {
        Some("offset_limit")
    } else if byte_limited {
        Some("byte_limit")
    } else if more {
        Some("page_limit")
    } else {
        None
    };

    result["groups"] = Value::Array(entries);
    result["truncated"] = json!(more);
    result["next_offset"] = json!(next_offset);
    result["truncation_reason"] = json!(truncation_reason);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uid(n: usize) -> String {
        format!("00000000-0000-0000-0000-{n:012x}")
    }

    fn group(index: usize, id: &str, name: Option<&str>) -> GroupTableRow {
        GroupTableRow {
            index,
            id: id.into(),
            name: name.map(str::to_owned),
            omitted_member_count: 0,
            missing_member_count: 0,
        }
    }

    fn obj(id: Option<&str>, group_indices: Vec<i64>, missing: bool) -> ObjectGroupRow {
        ObjectGroupRow {
            object_id: id.map(str::to_owned),
            group_indices,
            missing,
        }
    }

    #[test]
    fn prefix_membership_deduplicates_object_identity_and_counts_missing_rows() {
        let input = GroupTableInput {
            offset: 0,
            limit: 32,
            total_count: 32,
            total_objects: 5,
            groups: vec![group(7, &uid(100), Some("G"))],
            objects: vec![
                obj(Some(&uid(10)), vec![7, 7], false),
                obj(Some(&uid(10).to_ascii_uppercase()), vec![7], false),
                obj(Some(&uid(11)), vec![7], false),
                obj(None, vec![7, 7], false),
                obj(Some(&uid(12)), vec![7], true),
            ],
        };
        let page = discover_groups_prefix(input).unwrap();
        assert_eq!(page["groups"][0]["member_count"], 2);
        assert_eq!(
            page["groups"][0]["member_object_ids"],
            json!([uid(10), uid(11)])
        );
        assert_eq!(page["groups"][0]["missing_member_count"], 2);
        assert_eq!(page["next_offset"], 1);
    }

    #[test]
    fn prefix_probe_matches_full_page_at_first_rejected_unicode_member_row() {
        let input = GroupTableInput {
            offset: 9,
            limit: 32,
            total_count: 41,
            total_objects: 70,
            groups: (9..41)
                .map(|i| group(i * 2, &uid(i + 100), Some(&"🌪".repeat(300))))
                .collect(),
            objects: (1..=70)
                .map(|i| {
                    obj(
                        Some(&uid(i)),
                        (9..41).map(|g| (g * 2) as i64).collect(),
                        false,
                    )
                })
                .collect(),
        };
        let full = discover_groups(input.clone()).unwrap();
        let accepted = full["groups"].as_array().unwrap().len();
        assert!(accepted > 0 && accepted < 32);
        assert_eq!(full["truncation_reason"], "byte_limit");
        for count in 1..=accepted + 1 {
            let mut prefix = input.clone();
            prefix.groups.truncate(count);
            assert_eq!(discover_groups(prefix.clone()), Err("invalid_group_slice"));
            let page = discover_groups_prefix(prefix).unwrap();
            assert_eq!(page["limit"], 32);
            assert!(ascii_escaped_json_len(&page) <= MAX_CONTEXT_BYTES);
            if count <= accepted {
                assert_eq!(page["groups"].as_array().unwrap().len(), count);
                assert_eq!(page["next_offset"], 9 + count);
            } else {
                assert_eq!(page, full);
            }
        }
        let mut invalid = input.clone();
        invalid.groups.clear();
        assert_eq!(discover_groups_prefix(invalid), Err("invalid_group_slice"));
        let mut invalid = input;
        invalid.groups.push(group(999, &uid(999), Some("extra")));
        assert_eq!(discover_groups_prefix(invalid), Err("invalid_group_slice"));
    }

    #[test]
    fn group_identity_is_separate_from_mutable_name_and_table_index() {
        let g1_id = uid(100).to_ascii_uppercase();
        let g2_id = uid(200);
        let obj_a = uid(10).to_ascii_uppercase();
        let obj_b = uid(11);
        let page = discover_groups(GroupTableInput {
            offset: 0,
            limit: 32,
            total_count: 2,
            total_objects: 2,
            groups: vec![
                group(0, &g1_id, Some("DuplicateName")),
                group(1, &g2_id, Some("DuplicateName")),
            ],
            objects: vec![
                obj(Some(&obj_a), vec![0, 0, 1], false),
                obj(Some(&obj_b), vec![1], false),
            ],
        })
        .unwrap();

        assert_eq!(page["groups"].as_array().unwrap().len(), 2);
        assert_eq!(page["groups"][0]["group_id"], uid(100));
        assert_eq!(page["groups"][0]["index"], 0);
        assert_eq!(page["groups"][0]["name"], "DuplicateName");
        assert_eq!(page["groups"][0]["identity_scope"], IDENTITY_SCOPE);
        assert_eq!(page["groups"][0]["member_count"], 1);
        assert_eq!(page["groups"][0]["member_object_ids"], json!([uid(10)]));

        // Simulate renaming and table compaction shifting g2 from index 1 -> index 0.
        let shifted = discover_groups(GroupTableInput {
            offset: 0,
            limit: 32,
            total_count: 1,
            total_objects: 2,
            groups: vec![group(0, &g2_id, Some("RenamedGroup"))],
            objects: vec![
                obj(Some(&obj_a), vec![0], false),
                obj(Some(&obj_b), vec![0], false),
            ],
        })
        .unwrap();
        assert_eq!(shifted["groups"][0]["group_id"], g2_id);
        assert_eq!(shifted["groups"][0]["index"], 0);
        assert_eq!(shifted["groups"][0]["name"], "RenamedGroup");
        assert_eq!(
            shifted["groups"][0]["member_object_ids"],
            json!([uid(10), uid(11)])
        );
    }

    #[test]
    fn missing_objects_and_dangling_indices_are_handled_explicitly() {
        let page = discover_groups(GroupTableInput {
            offset: 0,
            limit: 32,
            total_count: 2,
            total_objects: 5,
            groups: vec![
                group(0, &uid(1), Some("WithMissing")),
                group(1, &uid(2), None),
            ],
            objects: vec![
                obj(Some(&uid(10)), vec![0, 99, -1], false),
                obj(None, vec![0], false),
                obj(Some(NIL_UUID), vec![0], false),
                obj(Some(&uid(11)), vec![0], true),
                obj(Some(&uid(12)), vec![99], false),
            ],
        })
        .unwrap();

        assert_eq!(page["groups"][0]["member_count"], 1);
        assert_eq!(page["groups"][0]["member_object_ids"], json!([uid(10)]));
        assert_eq!(page["groups"][0]["missing_member_count"], 3);
        assert_eq!(page["groups"][1]["name"], "");
        assert_eq!(page["groups"][1]["member_count"], 0);
        assert_eq!(page["groups"][1]["member_object_ids"], json!([]));
        assert_eq!(page["groups"][1]["missing_member_count"], 0);
    }

    #[test]
    fn member_cap_unicode_byte_budget_and_cursor_ceiling_are_enforced() {
        let many_objects: Vec<ObjectGroupRow> = (1..=70)
            .map(|i| obj(Some(&uid(1000 + i)), vec![0], false))
            .collect();
        let capped = discover_groups(GroupTableInput {
            offset: 0,
            limit: 1,
            total_count: 1,
            total_objects: 70,
            groups: vec![group(0, &uid(1), Some("Big"))],
            objects: many_objects,
        })
        .unwrap();
        assert_eq!(capped["groups"][0]["member_count"], 70);
        assert_eq!(
            capped["groups"][0]["member_object_ids"]
                .as_array()
                .unwrap()
                .len(),
            64
        );
        assert_eq!(capped["groups"][0]["members_truncated"], true);

        let long_unicode: String = "\u{1F300}".repeat(300);
        let groups: Vec<GroupTableRow> = (0..32)
            .map(|i| group(i, &uid(i + 1), Some(&long_unicode)))
            .collect();
        let budgeted = discover_groups(GroupTableInput {
            offset: 0,
            limit: 32,
            total_count: 32,
            total_objects: 0,
            groups,
            objects: vec![],
        })
        .unwrap();
        assert_eq!(budgeted["truncated"], true);
        assert_eq!(budgeted["truncation_reason"], "byte_limit");
        let count = budgeted["groups"].as_array().unwrap().len();
        assert!(count > 0 && count < 32);
        assert_eq!(budgeted["next_offset"], count);
        assert!(ascii_escaped_json_len(&budgeted) <= MAX_CONTEXT_BYTES);
        for row in budgeted["groups"].as_array().unwrap() {
            assert_eq!(row["name"].as_str().unwrap().chars().count(), 256);
        }

        let ceiling_groups: Vec<GroupTableRow> = (10_000..10_032)
            .map(|i| group(i, &uid(i + 1), Some("G")))
            .collect();
        let at_ceiling = discover_groups(GroupTableInput {
            offset: 10_000,
            limit: 32,
            total_count: 10_050,
            total_objects: 0,
            groups: ceiling_groups,
            objects: vec![],
        })
        .unwrap();
        assert_eq!(at_ceiling["truncated"], true);
        assert_eq!(at_ceiling["next_offset"], Value::Null);
        assert_eq!(at_ceiling["truncation_reason"], "offset_limit");
    }

    #[test]
    fn invalid_bounds_ids_and_scan_limit_fail_closed() {
        assert_eq!(
            discover_groups(GroupTableInput {
                offset: 10_001,
                limit: 1,
                total_count: 0,
                total_objects: 0,
                groups: vec![],
                objects: vec![],
            }),
            Err("invalid_arguments")
        );
        assert_eq!(
            discover_groups(GroupTableInput {
                offset: 0,
                limit: 33,
                total_count: 0,
                total_objects: 0,
                groups: vec![],
                objects: vec![],
            }),
            Err("invalid_arguments")
        );
        assert_eq!(
            discover_groups(GroupTableInput {
                offset: 0,
                limit: 1,
                total_count: 1,
                total_objects: 10_001,
                groups: vec![group(0, &uid(1), Some("G"))],
                objects: vec![],
            }),
            Err("scan_limit")
        );
        assert_eq!(
            discover_groups(GroupTableInput {
                offset: 0,
                limit: 1,
                total_count: 1,
                total_objects: 0,
                groups: vec![group(0, NIL_UUID, Some("G"))],
                objects: vec![],
            }),
            Err("invalid_group_id")
        );
        assert_eq!(
            discover_groups(GroupTableInput {
                offset: 0,
                limit: 2,
                total_count: 2,
                total_objects: 0,
                groups: vec![
                    group(0, &uid(1), Some("A")),
                    group(1, &uid(1).to_ascii_uppercase(), Some("B")),
                ],
                objects: vec![],
            }),
            Err("duplicate_group_id")
        );
        assert_eq!(
            discover_groups(GroupTableInput {
                offset: 0,
                limit: 1,
                total_count: 1,
                total_objects: 1,
                groups: vec![group(0, &uid(1), Some("A"))],
                objects: vec![obj(Some("not-a-uuid"), vec![0], false)],
            }),
            Err("invalid_object_id")
        );
    }
}
