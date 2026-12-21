// SPDX-License-Identifier: GPL-3.0-or-later
//! Stable-identity group table snapshot/restore plan shared between `document_mirror`
//! and `application_core` (#667).
//! SDK access stays in the host; this owns ID/index mapping, sparse slots and bounds.

use std::collections::{BTreeMap, BTreeSet};

pub const MAX_SLOTS: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupSlotRow {
    pub id: String,
    pub name: String,
    pub index: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedGroupSlot {
    pub is_hole: bool,
    pub id: String,
    pub name: String,
    pub index: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupRestorePlan {
    pub slots: Vec<PlannedGroupSlot>,
    pub holes: Vec<String>,
    pub members: Vec<Vec<usize>>,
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

fn index(rows: &[GroupSlotRow]) -> Result<BTreeMap<usize, &GroupSlotRow>, &'static str> {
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
    current: &[GroupSlotRow],
    target: &[GroupSlotRow],
    members: &[Vec<i64>],
) -> Result<GroupRestorePlan, &'static str> {
    let old = index(current)?;
    let new = index(target)?;
    if members.len() > 100_000 || members.iter().any(|m| m.len() > MAX_SLOTS) {
        return Err("scan_limit");
    }
    let by_id: BTreeMap<_, _> = new
        .values()
        .map(|r| (r.id.to_ascii_lowercase(), r.index))
        .collect();
    let mut mapped = Vec::with_capacity(members.len());
    for groups in members {
        let mut out = BTreeSet::new();
        for &slot in groups {
            let row = old
                .get(&usize::try_from(slot).map_err(|_| "invalid_group_index")?)
                .ok_or("dangling_group_membership")?;
            if let Some(new_slot) = by_id.get(&row.id.to_ascii_lowercase()) {
                out.insert(*new_slot);
            }
        }
        mapped.push(out.into_iter().collect::<Vec<_>>());
    }
    let mut used: BTreeSet<_> = new.values().map(|r| r.id.to_ascii_lowercase()).collect();
    let mut slots = Vec::new();
    let mut holes = Vec::new();
    for i in 0..new.keys().next_back().map_or(0, |i| i + 1) {
        if let Some(row) = new.get(&i) {
            slots.push(PlannedGroupSlot {
                is_hole: false,
                id: row.id.clone(),
                name: row.name.clone(),
                index: i,
            });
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
            slots.push(PlannedGroupSlot {
                is_hole: true,
                id,
                name: format!("__undo_slot_{i}"),
                index: i,
            });
        }
    }
    Ok(GroupRestorePlan {
        slots,
        holes,
        members: mapped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(index: usize, n: u64) -> GroupSlotRow {
        GroupSlotRow {
            id: format!("00000000-0000-0000-0000-{n:012x}"),
            name: format!("G{n}"),
            index,
        }
    }

    #[test]
    fn stable_ids_not_positions_preserve_sparse_members() {
        let p = plan(
            &[row(1, 1), row(3, 2)],
            &[row(2, 1), row(4, 2)],
            &[vec![1, 3]],
        )
        .unwrap();
        assert_eq!(p.members, vec![vec![2, 4]]);
        assert_eq!(p.slots.len(), 5);
        assert_eq!(p.holes.len(), 3);
        assert!(p.slots[0].is_hole);
        assert!(!p.slots[2].is_hole);
    }

    #[test]
    fn duplicate_nil_dangling_and_scan_refused() {
        assert_eq!(plan(&[], &[row(0, 0)], &[]), Err("invalid_group_id"));
        assert_eq!(
            plan(&[], &[row(0, 1), row(1, 1)], &[]),
            Err("duplicate_group_id")
        );
        assert_eq!(
            plan(&[row(1, 1)], &[], &[vec![0]]),
            Err("dangling_group_membership")
        );
        assert_eq!(plan(&[], &[row(MAX_SLOTS, 1)], &[]), Err("scan_limit"));
    }
}
