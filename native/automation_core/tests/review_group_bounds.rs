use narwhal_automation::groups::{GroupTableInput, GroupTableRow, ObjectGroupRow, discover_groups};
#[test]
fn public_member_contract_is_literal_64_not_a_shared_test_constant() {
    let result = discover_groups(GroupTableInput {
        offset: 0,
        limit: 1,
        total_count: 1,
        total_objects: 75,
        groups: vec![GroupTableRow {
            index: 0,
            id: "00000000-0000-0000-0000-000000000001".into(),
            name: Some("Group".into()),
            omitted_member_count: 0,
            missing_member_count: 0,
        }],
        objects: (1..=75)
            .map(|i| ObjectGroupRow {
                object_id: Some(format!("00000000-0000-0000-0001-{i:012x}")),
                group_indices: vec![0],
                missing: false,
            })
            .collect(),
    })
    .unwrap();
    assert_eq!(result["groups"][0]["member_count"], 75);
    assert_eq!(
        result["groups"][0]["member_object_ids"]
            .as_array()
            .unwrap()
            .len(),
        64
    );
    assert_eq!(result["groups"][0]["members_truncated"], true);
}

#[test]
fn repeated_object_rows_do_not_inflate_membership() {
    let result = discover_groups(GroupTableInput {
        offset: 0,
        limit: 1,
        total_count: 1,
        total_objects: 2,
        groups: vec![GroupTableRow {
            index: 7,
            id: "00000000-0000-0000-0000-000000000001".into(),
            name: None,
            omitted_member_count: 0,
            missing_member_count: 0,
        }],
        objects: (0..2)
            .map(|_| ObjectGroupRow {
                object_id: Some("00000000-0000-0000-0000-000000000002".into()),
                group_indices: vec![7, 7],
                missing: false,
            })
            .collect(),
    })
    .unwrap();
    assert_eq!(result["groups"][0]["member_count"], 1);
    assert_eq!(
        result["groups"][0]["member_object_ids"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
