use narwhal_automation::narwhal_workflow_json;
use serde_json::{Value, json};
fn call(value: Value) -> Value {
    let raw = serde_json::to_vec(&value).unwrap();
    let mut out = vec![0u8; 524288];
    let n =
        unsafe { narwhal_workflow_json(0, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len()) };
    assert!(n > 0);
    serde_json::from_slice(&out[..n as usize]).unwrap()
}
#[test]
fn restore_wire_rejects_invalid_ids_without_session_authority() {
    let row = json!({"Id":"00000000-0000-0000-0000-000000000000","Name":"nil","Index":1});
    let result = call(json!({"op":"group_restore_plan","current":[],"target":[row],"members":[]}));
    assert_eq!(result["status"], "failed");
    assert_eq!(result["code"], "invalid_group_id");
}
#[test]
fn creation_wire_does_not_carry_authority_or_accept_extra_fields() {
    let result = call(
        json!({"op":"validate_create_group","groups":[],"objects":[],"layers":[],"name":null,"new_id":"00000000-0000-0000-0000-000000000001","approved":true}),
    );
    assert_eq!(result["status"], "failed");
    assert_eq!(result["code"], "invalid_request");
}
