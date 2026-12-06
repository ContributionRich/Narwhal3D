use narwhal_automation::workspace::{NamedLayerRow, validate_create_layer};
#[test]
fn nil_layer_row_is_not_a_stable_identity() {
    let layers = vec![NamedLayerRow {
        id: "00000000-0000-0000-0000-000000000000".into(),
        name: "Invalid".into(),
        parent_id: None,
        visible: true,
        locked: false,
    }];
    assert_eq!(
        validate_create_layer(layers, "New", None),
        Err("invalid_layer_id")
    );
}

#[test]
fn action_requires_explicit_parent_even_for_root() {
    use narwhal_automation::modeling::Action;
    use serde_json::json;
    assert!(
        serde_json::from_value::<Action>(json!({"op":"create_layer","name":"X","color":null}))
            .is_err()
    );
    assert!(
        serde_json::from_value::<Action>(
            json!({"op":"create_layer","name":"X","parent_id":null,"color":null})
        )
        .is_ok()
    );
}

#[test]
fn validation_wire_requires_explicit_parent_even_for_root() {
    use narwhal_automation::conversation::Input;
    use serde_json::json;
    assert!(
        serde_json::from_value::<Input>(
            json!({"op":"validate_create_layer","layers":[],"name":"X"})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<Input>(
            json!({"op":"validate_create_layer","layers":[],"name":"X","parent_id":null})
        )
        .is_ok()
    );
}
