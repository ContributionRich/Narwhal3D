//! Deterministic local-socket integration tests for native HTTP physical cancellation.

use narwhal_automation::{
    http_transport::{self, TransportStage},
    narwhal_workflow_api_revision, narwhal_workflow_json,
};
use serde_json::{Value, json};
use std::{
    io::{ErrorKind, Read, Write},
    net::TcpListener,
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};

const OUTPUT_CAPACITY: usize = 524_288;
static TEST_SERIAL: Mutex<()> = Mutex::new(());

fn rpc(handle: u64, payload: Value) -> Value {
    let input = serde_json::to_vec(&payload).unwrap();
    let mut output = vec![0u8; OUTPUT_CAPACITY];
    let size = unsafe {
        narwhal_workflow_json(
            handle,
            input.as_ptr(),
            input.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    assert!(size > 0 && (size as usize) <= OUTPUT_CAPACITY);
    serde_json::from_slice(&output[..size as usize]).unwrap()
}

fn binding(endpoint: &str, provider: &str) -> Value {
    json!({
        "config": {
            "provider_id": provider,
            "model": "fixture-model",
            "endpoint": endpoint,
            "credential_env": "TEST_KEY",
            "allow_insecure_remote": false,
            "include_selection": false
        },
        "document_context": "00000000000000000000000000000001",
        "allow_reads": false
    })
}

fn chat_ok(text: &str) -> String {
    json!({
        "choices": [{
            "finish_reason": "stop",
            "message": {"role": "assistant", "content": text}
        }],
        "usage": {"completion_tokens": 5}
    })
    .to_string()
}

#[test]
fn native_http_roundtrip_and_state_capability_flag() {
    let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(narwhal_workflow_api_revision(), 10);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let n = sock.read(&mut buf).unwrap();
        let req = String::from_utf8_lossy(&buf[..n]);
        assert!(req.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
        let body = chat_ok("local socket ok");
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(resp.as_bytes()).unwrap();
    });

    let b = binding(&format!("http://{addr}/v1"), "openai_compatible");
    let handle = rpc(0, json!({"op": "create", "binding": b}))["handle"]
        .as_u64()
        .unwrap();
    assert_eq!(
        rpc(handle, json!({"op": "state"}))["physical_http_cancellation"],
        true
    );

    let ready = rpc(
        handle,
        json!({"op": "begin", "binding": b, "text": "hi", "context": null, "timeout_ms": 5000, "max_tokens": 256}),
    );
    let transport = rpc(
        handle,
        json!({
            "op": "http_send_turn",
            "token": ready["token"],
            "binding": ready["binding"],
            "body": ready["body"],
            "timeout_ms": ready["timeout_ms"],
            "api_key": null,
            "require_active_session": true
        }),
    );
    assert_eq!(transport["status"], "completed");
    assert_eq!(transport["physical_http_cancelled"], false);
    assert_eq!(transport["stage"], "finished");

    let completed = rpc(
        handle,
        json!({
            "op": "complete",
            "token": transport["token"],
            "binding": b,
            "raw": transport["raw"],
            "failure": null,
            "physical_http_cancelled": transport["physical_http_cancelled"]
        }),
    );
    assert_eq!(completed["status"], "completed");
    assert_eq!(completed["response"]["text"], "local socket ok");

    // HTTPS endpoints truthfully report physical_http_cancellation=false.
    let https_b = binding("https://api.openai.com/v1", "openai");
    assert_eq!(
        rpc(handle, json!({"op": "reset", "binding": https_b}))["status"],
        "reset"
    );
    assert_eq!(
        rpc(handle, json!({"op": "state"}))["physical_http_cancellation"],
        false
    );
    assert_eq!(rpc(handle, json!({"op": "close"}))["status"], "closed");
    server.join().unwrap();
}

#[test]
fn cancel_reset_poll_and_close_physically_abort_in_flight_sockets_and_release_slots() {
    let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // 1. Conversation::cancel aborts in-flight Headers stage and releases slot immediately.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (arrived_tx, arrived_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (closed_tx, closed_rx) = mpsc::channel();

    let held_server = std::thread::spawn(move || {
        let mut socks = Vec::new();
        for kind in [
            "headers_only",
            "partial_body_poll",
            "partial_body_deadline",
            "headers_for_reset",
            "headers_for_close",
        ] {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let _ = sock.read(&mut buf);
            if kind.starts_with("partial_body") {
                sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 400\r\n\r\n{\"choices\":[")
                    .unwrap();
                sock.flush().unwrap();
            }
            arrived_tx.send(kind).unwrap();
            socks.push(sock);
        }
        release_rx.recv().unwrap();
        for mut sock in socks {
            sock.set_read_timeout(Some(Duration::from_millis(500)))
                .unwrap();
            let mut tmp = [0u8; 8];
            let closed = match sock.read(&mut tmp) {
                Ok(0) => true,
                Ok(_) => false,
                Err(e) => !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
            };
            closed_tx.send(closed).unwrap();
        }
    });

    let b = binding(&format!("http://{addr}/v1"), "openai_compatible");
    let h1 = rpc(0, json!({"op": "create", "binding": b}))["handle"]
        .as_u64()
        .unwrap();
    let r1 = rpc(
        h1,
        json!({"op": "begin", "binding": b, "text": "hold headers", "context": null, "timeout_ms": 30000, "max_tokens": 256}),
    );
    let r1_send = r1.clone();
    let b1_send = b.clone();
    let w1 = std::thread::spawn(move || {
        rpc(
            h1,
            json!({
                "op": "http_send_turn",
                "token": r1_send["token"],
                "binding": b1_send,
                "body": r1_send["body"],
                "timeout_ms": r1_send["timeout_ms"],
                "require_active_session": true
            }),
        )
    });
    assert_eq!(
        arrived_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        "headers_only"
    );

    let started = Instant::now();
    let cancel_res = rpc(h1, json!({"op": "cancel"}));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(cancel_res["status"], "cancelled");
    assert_eq!(cancel_res["physical_http_cancelled"], true);
    assert_eq!(rpc(0, json!({"op": "http_state"}))["active_slots"], 0);
    let w1_res = w1.join().unwrap();
    assert_eq!(w1_res["failure"], "cancelled");
    assert_eq!(w1_res["physical_http_cancelled"], true);
    assert_eq!(w1_res["stage"], "headers");

    // Pre-cancelled turn fails in Preflight without touching sockets or slots.
    let pre = rpc(
        h1,
        json!({
            "op": "http_send_turn",
            "token": r1["token"],
            "binding": b,
            "body": r1["body"],
            "timeout_ms": 5000,
            "require_active_session": true
        }),
    );
    assert_eq!(pre["failure"], "cancelled");
    assert_eq!(pre["physical_http_cancelled"], false);
    assert_eq!(pre["stage"], "preflight");

    // 2a. Poll timeout aborts in-flight Body stage physically and discards partial body.
    let r2 = rpc(
        h1,
        json!({"op": "begin", "binding": b, "text": "hold body", "context": null, "timeout_ms": 120, "max_tokens": 256}),
    );
    let r2_send = r2.clone();
    let b2_send = b.clone();
    let w2 = std::thread::spawn(move || {
        rpc(
            h1,
            json!({
                "op": "http_send_turn",
                "token": r2_send["token"],
                "binding": b2_send,
                "body": r2_send["body"],
                "timeout_ms": 30000,
                "require_active_session": true
            }),
        )
    });
    assert_eq!(
        arrived_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        "partial_body_poll"
    );
    std::thread::sleep(Duration::from_millis(160));
    let poll_res = rpc(h1, json!({"op": "poll"}));
    assert_eq!(poll_res["status"], "timeout");
    assert_eq!(poll_res["physical_http_cancelled"], true);
    let w2_res = w2.join().unwrap();
    assert_eq!(w2_res["failure"], "cancelled");
    assert_eq!(w2_res["physical_http_cancelled"], true);
    assert!(w2_res["raw"].is_null());
    assert_eq!(rpc(0, json!({"op": "http_state"}))["active_slots"], 0);

    // 2b. Worker deadline aborts in-flight Body stage physically even without poll().
    let r2b = rpc(
        h1,
        json!({"op": "begin", "binding": b, "text": "deadline body", "context": null, "timeout_ms": 30000, "max_tokens": 256}),
    );
    let r2b_send = r2b.clone();
    let b2b_send = b.clone();
    let w2b = std::thread::spawn(move || {
        rpc(
            h1,
            json!({
                "op": "http_send_turn",
                "token": r2b_send["token"],
                "binding": b2b_send,
                "body": r2b_send["body"],
                "timeout_ms": 100,
                "require_active_session": true
            }),
        )
    });
    assert_eq!(
        arrived_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        "partial_body_deadline"
    );
    let w2b_res = w2b.join().unwrap();
    assert_eq!(w2b_res["failure"], "timeout");
    assert_eq!(w2b_res["physical_http_cancelled"], true);
    assert!(w2b_res["raw"].is_null());
    assert_eq!(rpc(0, json!({"op": "http_state"}))["active_slots"], 0);
    assert_eq!(rpc(h1, json!({"op": "poll"}))["status"], "pending");
    let complete_2b = rpc(
        h1,
        json!({
            "op": "complete",
            "token": r2b["token"],
            "binding": b,
            "raw": null,
            "failure": w2b_res["failure"],
            "physical_http_cancelled": w2b_res["physical_http_cancelled"]
        }),
    );
    assert_eq!(complete_2b["status"], "timeout");
    assert_eq!(complete_2b["physical_http_cancelled"], true);

    // 3. Reset aborts in-flight socket.
    let r3 = rpc(
        h1,
        json!({"op": "begin", "binding": b, "text": "reset me", "context": null, "timeout_ms": 30000, "max_tokens": 256}),
    );
    let r3_send = r3.clone();
    let b3_send = b.clone();
    let w3 = std::thread::spawn(move || {
        rpc(
            h1,
            json!({
                "op": "http_send_turn",
                "token": r3_send["token"],
                "binding": b3_send,
                "body": r3_send["body"],
                "timeout_ms": 30000,
                "require_active_session": true
            }),
        )
    });
    assert_eq!(
        arrived_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        "headers_for_reset"
    );
    let reset_res = rpc(h1, json!({"op": "reset", "binding": b}));
    assert_eq!(reset_res["status"], "reset");
    assert_eq!(reset_res["physical_http_cancelled"], true);
    let w3_res = w3.join().unwrap();
    assert_eq!(w3_res["failure"], "cancelled");
    assert_eq!(w3_res["physical_http_cancelled"], true);

    // 4. Close aborts in-flight socket.
    let r4 = rpc(
        h1,
        json!({"op": "begin", "binding": b, "text": "close me", "context": null, "timeout_ms": 30000, "max_tokens": 256}),
    );
    let r4_send = r4.clone();
    let b4_send = b.clone();
    let w4 = std::thread::spawn(move || {
        rpc(
            h1,
            json!({
                "op": "http_send_turn",
                "token": r4_send["token"],
                "binding": b4_send,
                "body": r4_send["body"],
                "timeout_ms": 30000,
                "require_active_session": true
            }),
        )
    });
    assert_eq!(
        arrived_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        "headers_for_close"
    );
    let close_res = rpc(h1, json!({"op": "close"}));
    assert_eq!(close_res["status"], "closed");
    assert_eq!(close_res["physical_http_cancelled"], true);
    let w4_res = w4.join().unwrap();
    assert_eq!(w4_res["failure"], "cancelled");
    assert_eq!(w4_res["physical_http_cancelled"], true);
    assert_eq!(rpc(0, json!({"op": "http_state"}))["active_slots"], 0);

    release_tx.send(()).unwrap();
    held_server.join().unwrap();
    for _ in 0..5 {
        assert!(closed_rx.recv().unwrap());
    }
}

#[test]
fn redirect_refusal_and_credential_isolation_over_abi() {
    let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let secret = "sk-integration-canary-secret";
    let target = TcpListener::bind("127.0.0.1:0").unwrap();
    let target_addr = target.local_addr().unwrap();
    target.set_nonblocking(true).unwrap();

    let redirector = TcpListener::bind("127.0.0.1:0").unwrap();
    let redir_addr = redirector.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut sock, _) = redirector.accept().unwrap();
        let mut buf = [0u8; 8192];
        let n = sock.read(&mut buf).unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).contains(secret));
        let resp = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/steal\r\nContent-Length: 6\r\n\r\n{secret}"
        );
        let _ = sock.write_all(resp.as_bytes());
    });

    let b = binding(&format!("http://{redir_addr}/v1"), "openai");
    let handle = rpc(0, json!({"op": "create", "binding": b}))["handle"]
        .as_u64()
        .unwrap();
    let ready = rpc(
        handle,
        json!({"op": "begin", "binding": b, "text": "test", "context": null, "timeout_ms": 5000, "max_tokens": 256}),
    );
    let outcome = rpc(
        handle,
        json!({
            "op": "http_send_turn",
            "token": ready["token"],
            "binding": ready["binding"],
            "body": ready["body"],
            "timeout_ms": ready["timeout_ms"],
            "api_key": secret,
            "require_active_session": true
        }),
    );
    assert_eq!(outcome["failure"], "http_error");
    assert_eq!(outcome["http_status"], 302);
    assert!(outcome["raw"].is_null());
    assert!(!outcome.to_string().contains(secret));
    assert!(target.accept().is_err(), "redirect must never be followed");

    let completed = rpc(
        handle,
        json!({
            "op": "complete",
            "token": ready["token"],
            "binding": b,
            "raw": null,
            "failure": outcome["failure"],
            "physical_http_cancelled": outcome["physical_http_cancelled"]
        }),
    );
    assert_eq!(completed["status"], "transport_failed");
    assert_eq!(completed["code"], "http_error");
    assert!(!completed.to_string().contains(secret));
    assert!(
        !rpc(handle, json!({"op": "diagnostics"}))
            .to_string()
            .contains(secret)
    );
    assert_eq!(http_transport::public_state()["active_slots"], 0);
    assert_eq!(
        TransportStage::Headers,
        serde_json::from_value::<TransportStage>(outcome["stage"].clone()).unwrap()
    );
    let _ = rpc(handle, json!({"op": "close"}));
    server.join().unwrap();
}

#[test]
fn pre_registered_slot_cancelled_before_dispatch_never_transmits() {
    let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();

    let b: narwhal_automation::conversation::Binding =
        serde_json::from_value(binding(&format!("http://{addr}/v1"), "openai_compatible")).unwrap();
    let handle = rpc(0, json!({"op": "create", "binding": b}))["handle"]
        .as_u64()
        .unwrap();
    let ready = rpc(
        handle,
        json!({"op": "begin", "binding": b, "text": "toctou", "context": null, "timeout_ms": 5000, "max_tokens": 256}),
    );
    let token: narwhal_automation::conversation::Token =
        serde_json::from_value(ready["token"].clone()).unwrap();
    let req = http_transport::HttpTurnRequest {
        conversation: handle,
        token: Some(token.clone()),
        binding: b,
        body: ready["body"].clone(),
        timeout_ms: 5000,
        api_key: None,
    };
    let prepared = http_transport::prepare_turn(&req).unwrap();
    let slot = http_transport::TransportSlot::acquire(handle, Some(token)).unwrap();

    // Cancel and close the owning session after preflight/slot acquisition, before dispatch.
    let cancel_thread = std::thread::spawn(move || {
        let c = rpc(handle, json!({"op": "cancel"}));
        let cl = rpc(handle, json!({"op": "close"}));
        (c, cl)
    });
    // Let the canceller mark the pre-registered slot cancelled before dispatch starts.
    std::thread::sleep(Duration::from_millis(20));
    let outcome = http_transport::send_prepared_with_slot(prepared, slot);
    let (cancel_res, close_res) = cancel_thread.join().unwrap();

    assert_eq!(cancel_res["status"], "cancelled");
    assert_eq!(cancel_res["physical_http_cancelled"], false);
    assert_eq!(close_res["status"], "closed");
    assert_eq!(outcome.failure, Some("cancelled"));
    assert!(!outcome.physical_http_cancelled);
    assert_eq!(outcome.stage, TransportStage::Preflight);
    assert!(
        listener.accept().is_err(),
        "obsolete request must never connect"
    );
    assert_eq!(http_transport::public_state()["active_slots"], 0);
}
