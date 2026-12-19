// SPDX-License-Identifier: GPL-3.0-or-later
//! Subprocess invocation tests against the compiled `narwhal-automation` helper
//! for MCP private-configuration retention and owned-child reaping policy.

use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn invoke_helper(args: &[&str], request: &str) -> (i32, Value, Vec<u8>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_narwhal-automation"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn narwhal-automation");
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(request.as_bytes())
            .expect("write helper stdin");
    }
    let output = child.wait_with_output().expect("wait helper");
    assert!(
        output.stderr.is_empty(),
        "helper wrote to stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reply: Value = serde_json::from_slice(&output.stdout).expect("helper reply JSON");
    (output.status.code().unwrap_or(-1), reply, output.stderr)
}

#[test]
fn compiled_helper_private_config_retention_both_dispatch_routes() {
    for args in [
        &["--mcp-launch-plan"][..],
        &["launch-policy", "mcp-private-lifecycle"][..],
    ] {
        // Unused config -> delete.
        let (code, reply, _) = invoke_helper(
            args,
            &json!({
                "op": "private_config_retention",
                "launch_attempted": false,
                "app_state": "absent",
            })
            .to_string(),
        );
        assert_eq!(code, 0);
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["value"]["delete_dir"], true);
        assert_eq!(reply["value"]["retain"], false);
        assert_eq!(reply["value"]["wait_app"], false);
        assert_eq!(reply["value"]["signal_app"], false);

        // Ambiguous attempted spawn -> retain, never signal app.
        let (code, reply, _) = invoke_helper(
            args,
            &json!({
                "op": "private_config_retention",
                "launch_attempted": true,
                "app_state": "absent",
            })
            .to_string(),
        );
        assert_eq!(code, 0);
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["value"]["retain"], true);
        assert_eq!(reply["value"]["delete_dir"], false);
        assert_eq!(reply["value"]["signal_app"], false);

        // Live visible app -> retain, never signal app.
        let (code, reply, _) = invoke_helper(
            args,
            &json!({
                "op": "private_config_retention",
                "launch_attempted": true,
                "app_state": "running",
            })
            .to_string(),
        );
        assert_eq!(code, 0);
        assert_eq!(reply["value"]["retain"], true);
        assert_eq!(reply["value"]["delete_dir"], false);
        assert_eq!(reply["value"]["signal_app"], false);

        // Exited app -> wait(0) and delete, never signal app.
        let (code, reply, _) = invoke_helper(
            args,
            &json!({
                "op": "private_config_retention",
                "launch_attempted": true,
                "app_state": "exited",
            })
            .to_string(),
        );
        assert_eq!(code, 0);
        assert_eq!(reply["value"]["retain"], false);
        assert_eq!(reply["value"]["wait_app"], true);
        assert_eq!(reply["value"]["delete_dir"], true);
        assert_eq!(reply["value"]["signal_app"], false);
    }
}

#[test]
fn compiled_helper_reap_owned_escalation_and_unreaped_second_child() {
    let args = ["--mcp-launch-plan"];
    let (code, init_reply, _) = invoke_helper(
        &args,
        &json!({
            "op": "reap_owned",
            "phase": "init",
            "alive": [true, true],
            "now_ns": 1_000_000_000u64,
        })
        .to_string(),
    );
    assert_eq!(code, 0);
    assert_eq!(init_reply["value"]["action"], "terminate_batch");
    assert_eq!(init_reply["value"]["indices"], json!([0, 1]));

    // Start WaitTerminate shared 2s phase.
    let (code, w0, _) = invoke_helper(
        &args,
        &json!({
            "op": "reap_owned",
            "phase": "step",
            "state": init_reply["value"]["state"],
            "now_ns": 1_010_000_000u64,
        })
        .to_string(),
    );
    assert_eq!(code, 0);
    assert_eq!(w0["value"]["action"], "wait");
    assert_eq!(w0["value"]["index"], 0);
    assert!((w0["value"]["timeout"].as_f64().unwrap() - 2.0).abs() < 1e-9);

    // Child 0 times out -> helper escalates to kill on child 0.
    let (code, k0, _) = invoke_helper(
        &args,
        &json!({
            "op": "reap_owned",
            "phase": "step",
            "state": w0["value"]["state"],
            "outcome": "timeout",
            "now_ns": 3_010_000_000u64,
        })
        .to_string(),
    );
    assert_eq!(code, 0);
    assert_eq!(k0["value"]["action"], "kill");
    assert_eq!(k0["value"]["index"], 0);

    // After killing child 0, still waits for child 1 (remaining timeout 0.0s).
    let (code, w1, _) = invoke_helper(
        &args,
        &json!({
            "op": "reap_owned",
            "phase": "step",
            "state": k0["value"]["state"],
            "now_ns": 3_020_000_000u64,
        })
        .to_string(),
    );
    assert_eq!(code, 0);
    assert_eq!(w1["value"]["action"], "wait");
    assert_eq!(w1["value"]["index"], 1);
    assert_eq!(w1["value"]["timeout"], 0.0);

    // Child 1 exited -> start WaitFinal shared 2s phase.
    let (code, f0, _) = invoke_helper(
        &args,
        &json!({
            "op": "reap_owned",
            "phase": "step",
            "state": w1["value"]["state"],
            "outcome": "exited",
            "now_ns": 3_025_000_000u64,
        })
        .to_string(),
    );
    assert_eq!(code, 0);
    assert_eq!(f0["value"]["action"], "wait");
    assert_eq!(f0["value"]["index"], 0);
    assert!((f0["value"]["timeout"].as_f64().unwrap() - 2.0).abs() < 1e-9);

    // Child 0 still unreapable -> helper MUST still wait on child 1.
    let (code, f1, _) = invoke_helper(
        &args,
        &json!({
            "op": "reap_owned",
            "phase": "step",
            "state": f0["value"]["state"],
            "outcome": "timeout",
            "now_ns": 5_025_000_000u64,
        })
        .to_string(),
    );
    assert_eq!(code, 0);
    assert_eq!(f1["value"]["action"], "wait");
    assert_eq!(f1["value"]["index"], 1);

    // After child 1 is waited on, helper refuses with static bounded kill error.
    let (code, end_reply, _) = invoke_helper(
        &args,
        &json!({
            "op": "reap_owned",
            "phase": "step",
            "state": f1["value"]["state"],
            "outcome": "exited",
            "now_ns": 5_030_000_000u64,
        })
        .to_string(),
    );
    assert_eq!(code, 1);
    assert_eq!(
        end_reply,
        json!({"ok": false, "error": "owned child did not exit after bounded kill"})
    );
}

#[test]
fn compiled_helper_reap_owned_clean_exit_and_empty_children() {
    let args = ["--mcp-launch-plan"];
    let (code, empty_reply, _) = invoke_helper(
        &args,
        &json!({"op": "reap_owned", "phase": "init", "alive": [], "now_ns": 1}).to_string(),
    );
    assert_eq!(code, 0);
    assert_eq!(empty_reply["value"], json!({"action": "done"}));

    let (code, init, _) = invoke_helper(
        &args,
        &json!({"op": "reap_owned", "phase": "init", "alive": [true], "now_ns": 100}).to_string(),
    );
    assert_eq!(code, 0);
    assert_eq!(init["value"]["action"], "terminate_batch");
    let (code, w0, _) = invoke_helper(
        &args,
        &json!({"op": "reap_owned", "phase": "step", "state": init["value"]["state"], "now_ns": 110})
            .to_string(),
    );
    assert_eq!(code, 0);
    assert_eq!(w0["value"]["action"], "wait");
    let (code, f0, _) = invoke_helper(
        &args,
        &json!({"op": "reap_owned", "phase": "step", "state": w0["value"]["state"], "outcome": "exited", "now_ns": 120})
            .to_string(),
    );
    assert_eq!(code, 0);
    assert_eq!(f0["value"]["action"], "wait");
    let (code, done, _) = invoke_helper(
        &args,
        &json!({"op": "reap_owned", "phase": "step", "state": f0["value"]["state"], "outcome": "exited", "now_ns": 130})
            .to_string(),
    );
    assert_eq!(code, 0);
    assert_eq!(done["value"], json!({"action": "done"}));
}

#[test]
fn compiled_helper_rejects_malformed_and_unknown_fields() {
    for bad in [
        r#"{"op":"private_config_retention","launch_attempted":true,"app_state":"absent","extra":1}"#,
        r#"{"op":"reap_owned","phase":"step","state":{"phase":"wait_terminate","child_count":1,"alive":[0,0],"cursor":0,"deadline_ns":100,"awaiting_wait":true,"unreaped":false},"outcome":"exited","now_ns":50}"#,
    ] {
        let (code, reply, _) = invoke_helper(&["launch-policy", "mcp-private-lifecycle"], bad);
        assert_eq!(code, 1);
        assert_eq!(
            reply,
            json!({"ok": false, "error": "invalid launch plan request"})
        );
    }
}
