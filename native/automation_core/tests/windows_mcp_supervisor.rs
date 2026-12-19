// SPDX-License-Identifier: GPL-3.0-or-later
//! Subprocess integration tests for `narwhal-automation --windows-mcp-supervisor`.
//!
//! Exercises the compiled binary against real loopback TCP peers and a compiled
//! fake child executable (zero mocked sockets, zero PATH/PYTHONPATH leakage).

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const SUPERVISOR_BIN: &str = env!("CARGO_BIN_EXE_narwhal-automation");

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);
static FAKE_PEER_DIR: OnceLock<PathBuf> = OnceLock::new();

struct TempWorkspace(PathBuf);

impl TempWorkspace {
    fn new(tag: &str) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "narwhal-win-sup-test-{}-{tag}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    fn write(&self, rel: &str, data: &[u8]) -> PathBuf {
        let path = self.path(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, data).unwrap();
        path
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const FAKE_PEER_SRC: &str = r#"
use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process,
    time::Duration,
};

fn read_line_bytes(stream: &mut TcpStream) -> Vec<u8> {
    let mut out = Vec::new();
    let mut b = [0u8; 1];
    while stream.read(&mut b).unwrap_or(0) == 1 {
        out.push(b[0]);
        if b[0] == b'\n' {
            break;
        }
    }
    out
}

fn write_atomic(path: &std::path::Path, data: &[u8]) {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, data).unwrap();
    fs::rename(&tmp, path).unwrap();
}

fn auth_connect(addr: &str, token: &str, suffix: &str) -> Result<(TcpStream, Vec<u8>), String> {
    let mut sock = TcpStream::connect(addr).map_err(|e| e.to_string())?;
    sock.set_read_timeout(Some(Duration::from_millis(600))).ok();
    let line = format!("narwhal-automation-auth-v1 {token}{suffix}\n");
    sock.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    sock.flush().ok();
    let ack = read_line_bytes(&mut sock);
    Ok((sock, ack))
}

fn run_app() {
    let cwd = env::current_dir().unwrap();
    let mode = fs::read_to_string(cwd.join("app-mode.txt")).unwrap();
    let mode = mode.trim();
    let has_openai = env::var_os("OPENAI_API_KEY").is_some();
    let has_pythonpath = env::var_os("PYTHONPATH").is_some();
    let opt_in = env::var("NARWHAL_AUTOMATION_OPT_IN").unwrap_or_default();
    fs::write(
        cwd.join("app-env-report.txt"),
        format!("openai={has_openai};pythonpath={has_pythonpath};opt_in={opt_in}"),
    )
    .unwrap();

    if mode == "app_exit_early" {
        process::exit(7);
    }
    if mode == "timeout" {
        std::thread::sleep(Duration::from_millis(800));
        return;
    }

    let bridge_addr = env::var("NARWHAL_AUTOMATION_ADDR").unwrap();
    let life_addr = env::var("NARWHAL_AUTOMATION_LIFETIME_ADDR").unwrap();
    let token = env::var("NARWHAL_AUTOMATION_TOKEN").unwrap();
    let nonce = env::var("NARWHAL_AUTOMATION_SESSION").unwrap();

    match mode {
        "prefix_extra" => {
            let (_sock, ack) = auth_connect(&bridge_addr, &token, "EXTRA").unwrap();
            write_atomic(&cwd.join("app-ack-bytes.bin"), &ack);
            return;
        }
        "wrong_token" => {
            let wrong = "f".repeat(64);
            let (_sock, ack) = auth_connect(&bridge_addr, &wrong, "").unwrap();
            write_atomic(&cwd.join("app-ack-bytes.bin"), &ack);
            return;
        }
        "truncated_token" => {
            let short = &token[..16];
            let (_sock, ack) = auth_connect(&bridge_addr, short, "").unwrap();
            write_atomic(&cwd.join("app-ack-bytes.bin"), &ack);
            return;
        }
        _ => {}
    }

    let (mut bridge, ack1) = auth_connect(&bridge_addr, &token, "").unwrap();
    assert_eq!(
        ack1,
        format!("narwhal-automation-auth-ok-v1 {token}\n").into_bytes()
    );
    // Single-peer listener must already be closed.
    let second_refused = TcpStream::connect(&bridge_addr).is_err();
    fs::write(
        cwd.join("second-peer-refused.txt"),
        if second_refused { "true" } else { "false" },
    )
    .unwrap();

    let (mut life, ack2) = auth_connect(&life_addr, &token, "").unwrap();
    assert_eq!(
        ack2,
        format!("narwhal-automation-auth-ok-v1 {token}\n").into_bytes()
    );

    if mode == "disconnect_before_ready" {
        drop(bridge);
        std::thread::sleep(Duration::from_millis(300));
        return;
    }
    if mode == "bad_ready" {
        bridge.write_all(b"narwhal-automation-ready-v1 wrong\n").unwrap();
        bridge.flush().ok();
        std::thread::sleep(Duration::from_millis(200));
        return;
    }

    bridge
        .write_all(format!("narwhal-automation-ready-v1 {nonce}\n").as_bytes())
        .unwrap();
    bridge.flush().unwrap();

    if mode == "revoke_lifetime_after_ready" {
        std::thread::sleep(Duration::from_millis(80));
        drop(life);
        std::thread::sleep(Duration::from_millis(300));
        return;
    }
    if mode == "invalid_lifetime_byte" {
        life.write_all(b"X").unwrap();
        life.flush().ok();
        std::thread::sleep(Duration::from_millis(300));
        return;
    }

    bridge.set_read_timeout(Some(Duration::from_secs(3))).ok();
    let req = read_line_bytes(&mut bridge);
    if !req.is_empty() {
        bridge.write_all(b"{\"pong\":true}\n").unwrap();
        bridge.flush().unwrap();
        // Keep the fake app alive until the relay/server closes after delivering pong.
        let mut eof_buf = [0u8; 1];
        let _ = bridge.read(&mut eof_buf);
    }
    if mode == "valid_keep_alive" {
        std::thread::sleep(Duration::from_millis(1200));
    }
}

fn run_server() {
    let cwd = env::current_dir().unwrap();
    fs::write(cwd.join("server-started.marker"), b"1").unwrap();
    let has_openai = env::var_os("OPENAI_API_KEY").is_some();
    let has_pythonpath = env::var_os("PYTHONPATH").is_some();
    let modeling = env::var("NARWHAL_AUTOMATION_MODELING").unwrap_or_default();
    fs::write(
        cwd.join("server-env-report.txt"),
        format!("openai={has_openai};pythonpath={has_pythonpath};modeling={modeling}"),
    )
    .unwrap();

    eprintln!("SECRET_CANARY=private");
    eprintln!("narwhal automation: initialization_failed");
    eprintln!("narwhal automation: initialization_failed");

    let addr = env::var("NARWHAL_AUTOMATION_ADDR").unwrap();
    let token = env::var("NARWHAL_AUTOMATION_TOKEN").unwrap();
    let (mut conn, ack) = auth_connect(&addr, &token, "").unwrap();
    assert_eq!(
        ack,
        format!("narwhal-automation-auth-ok-v1 {token}\n").into_bytes()
    );

    if cwd.join("server-hold.txt").exists() {
        let mut buf = [0u8; 64];
        while conn.read(&mut buf).unwrap_or(0) > 0 {}
        return;
    }

    let mut stdin = BufReader::new(std::io::stdin());
    let mut line = String::new();
    let n = stdin.read_line(&mut line).unwrap_or(0);
    if n > 0 {
        conn.write_all(line.as_bytes()).unwrap();
        conn.flush().unwrap();
        let reply = read_line_bytes(&mut conn);
        let mut stdout = std::io::stdout();
        stdout.write_all(&reply).unwrap();
        stdout.flush().unwrap();
    }
}

fn main() {
    if env::args().len() > 1 {
        run_app();
    } else {
        run_server();
    }
}
"#;

fn fake_peer_exe() -> PathBuf {
    let dir = FAKE_PEER_DIR.get_or_init(|| {
        let base = std::env::temp_dir().join(format!("narwhal-fake-peer-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let src = base.join("fake_peer.rs");
        fs::write(&src, FAKE_PEER_SRC).unwrap();
        let exe_name = if cfg!(windows) {
            "fake_peer.exe"
        } else {
            "fake_peer"
        };
        let bin = base.join(exe_name);
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
        let out = Command::new(rustc)
            .arg("--edition")
            .arg("2024")
            .arg(&src)
            .arg("-o")
            .arg(&bin)
            .output()
            .expect("rustc must compile fake_peer");
        assert!(
            out.status.success(),
            "rustc failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        base
    });
    let exe_name = if cfg!(windows) {
        "fake_peer.exe"
    } else {
        "fake_peer"
    };
    dir.join(exe_name)
}

fn stage_workspace(
    ws: &TempWorkspace,
    app_mode: &str,
    startup_timeout: f64,
    modeling: bool,
) -> PathBuf {
    let peer = fake_peer_exe();
    let app_name = if cfg!(windows) {
        "tools/blender-patched/blender.exe"
    } else {
        "tools/blender-patched/blender"
    };
    let srv_name = if cfg!(windows) {
        "runtime/windows-x86_64/bin/narwhal-automation.exe"
    } else {
        "runtime/windows-x86_64/bin/narwhal-automation"
    };
    let app_path = ws.path(app_name);
    let srv_path = ws.path(srv_name);
    fs::create_dir_all(app_path.parent().unwrap()).unwrap();
    fs::create_dir_all(srv_path.parent().unwrap()).unwrap();
    fs::copy(&peer, &app_path).unwrap();
    fs::copy(&peer, &srv_path).unwrap();
    ws.write("launch/bootstrap.py", b"# stub\n");
    ws.write("app-mode.txt", app_mode.as_bytes());
    let private_dir = ws.path("private");
    fs::create_dir_all(&private_dir).unwrap();

    let req = serde_json::json!({
        "op": "supervise",
        "runtime": {
            "root": ws.0.to_string_lossy(),
            "app": app_path.to_string_lossy(),
            "server": srv_path.to_string_lossy(),
            "bootstrap": ws.path("launch/bootstrap.py").to_string_lossy(),
            "key": "windows-x86_64",
            "version": "0.4.15-test"
        },
        "private_dir": private_dir.to_string_lossy(),
        "startup_timeout": startup_timeout,
        "modeling": modeling
    });
    ws.write("request.json", req.to_string().as_bytes())
}

fn run_supervisor_with_options(
    req_path: &Path,
    stdin_bytes: &[u8],
    close_stdin_immediately: bool,
) -> (i32, Vec<u8>, String, Duration) {
    let start = Instant::now();
    let mut child = Command::new(SUPERVISOR_BIN)
        .arg("--windows-mcp-supervisor")
        .arg("--request-file")
        .arg(req_path)
        .env("OPENAI_API_KEY", "private-canary")
        .env("PYTHONPATH", "C:\\evil")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child_stdin = child.stdin.take();
    if let Some(ref mut stdin) = child_stdin {
        let _ = stdin.write_all(stdin_bytes);
        let _ = stdin.flush();
    }
    if close_stdin_immediately {
        drop(child_stdin.take());
    }
    let mut child_stdout = child.stdout.take().unwrap();
    let mut child_stderr = child.stderr.take().unwrap();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = std::io::Read::read_to_end(&mut child_stdout, &mut buf);
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = std::io::Read::read_to_end(&mut child_stderr, &mut buf);
        buf
    });
    let wait_deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        match child.try_wait().unwrap() {
            Some(status) => break status,
            None if Instant::now() >= wait_deadline => {
                let _ = child.kill();
                let _ = child.wait();
                drop(child_stdin);
                let out = out_handle.join().unwrap_or_default();
                let err = err_handle.join().unwrap_or_default();
                panic!(
                    "supervisor timed out after 15s; stdout={}, stderr={}",
                    String::from_utf8_lossy(&out),
                    String::from_utf8_lossy(&err)
                );
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    drop(child_stdin);
    let elapsed = start.elapsed();
    let stdout = out_handle.join().unwrap();
    let stderr_bytes = err_handle.join().unwrap();
    let code = status.code().unwrap_or(-1);
    let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();
    assert!(
        !stderr.contains("private-canary"),
        "secret canary leaked to stderr: {stderr}"
    );
    (code, stdout, stderr, elapsed)
}

fn run_supervisor(req_path: &Path, stdin_bytes: &[u8]) -> (i32, Vec<u8>, String, Duration) {
    run_supervisor_with_options(req_path, stdin_bytes, false)
}

fn wait_for_file_bytes(path: &Path) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if let Ok(bytes) = fs::read(path) {
            return bytes;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn subprocess_valid_auth_relay_env_isolation_and_log_filter() {
    let ws = TempWorkspace::new("valid");
    let req_path = stage_workspace(&ws, "valid_keep_alive", 5.0, true);
    let (code, stdout, stderr, _elapsed) = run_supervisor(&req_path, b"{\"ping\":1}\n");
    assert_eq!(code, 0, "stderr={stderr}");
    assert_eq!(stdout, b"{\"pong\":true}\n");
    assert!(stderr.contains("narwhal-supervisor-state: launch_attempted"));
    // LogFilter forwards SAFE_LOGS once and suppresses SECRET_CANARY.
    assert_eq!(
        stderr
            .matches("narwhal automation: initialization_failed")
            .count(),
        1,
        "stderr={stderr}"
    );
    assert!(!stderr.contains("SECRET_CANARY"));
    // Verify sanitized environment on both app and server.
    assert_eq!(
        fs::read_to_string(ws.path("app-env-report.txt")).unwrap(),
        "openai=false;pythonpath=false;opt_in=new-app-reviewed-modeling-v1"
    );
    assert_eq!(
        fs::read_to_string(ws.path("server-env-report.txt")).unwrap(),
        "openai=false;pythonpath=false;modeling=reviewed-v1"
    );
    assert_eq!(
        fs::read_to_string(ws.path("second-peer-refused.txt")).unwrap(),
        "true"
    );
}

#[test]
fn subprocess_prefix_extension_adversary_refused_promptly_with_no_ack_and_no_server() {
    let ws = TempWorkspace::new("prefix_extra");
    let req_path = stage_workspace(&ws, "prefix_extra", 5.0, false);
    let (code, stdout, stderr, elapsed) = run_supervisor(&req_path, b"{\"ping\":1}\n");
    assert_eq!(code, 1, "stderr={stderr}");
    assert!(stdout.is_empty());
    assert!(
        stderr.contains("narwhal-supervisor-error: bridge authentication failed"),
        "stderr={stderr}"
    );
    assert!(
        elapsed < Duration::from_millis(2000),
        "prefix-extension must fail promptly without waiting for 5s timeout: {elapsed:?}"
    );
    assert!(
        wait_for_file_bytes(&ws.path("app-ack-bytes.bin")).is_empty(),
        "adversary must receive zero ack bytes"
    );
    assert!(
        !ws.path("server-started.marker").exists(),
        "server must NEVER be spawned on refused auth (zero read access)"
    );
}

#[test]
fn subprocess_wrong_and_truncated_tokens_refused_with_no_server() {
    for mode in ["wrong_token", "truncated_token"] {
        let ws = TempWorkspace::new(mode);
        let req_path = stage_workspace(&ws, mode, 5.0, false);
        let (code, stdout, stderr, elapsed) = run_supervisor(&req_path, b"");
        assert_eq!(code, 1, "{mode} stderr={stderr}");
        assert!(stdout.is_empty());
        assert!(
            stderr.contains("narwhal-supervisor-error: bridge authentication failed"),
            "{mode} stderr={stderr}"
        );
        assert!(elapsed < Duration::from_millis(2000));
        assert!(wait_for_file_bytes(&ws.path("app-ack-bytes.bin")).is_empty());
        assert!(!ws.path("server-started.marker").exists());
    }
}

#[test]
fn subprocess_app_exit_bad_ready_disconnect_and_timeout_fail_closed() {
    let ws_exit = TempWorkspace::new("app_exit");
    let req_exit = stage_workspace(&ws_exit, "app_exit_early", 5.0, false);
    let (code, stdout, stderr, _) = run_supervisor(&req_exit, b"");
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(
        stderr
            .contains("narwhal-supervisor-error: private application exited; read session closed")
    );
    assert!(stderr.contains("narwhal-supervisor-state: app_exited"));
    assert!(!ws_exit.path("server-started.marker").exists());

    let ws_ready = TempWorkspace::new("bad_ready");
    let req_ready = stage_workspace(&ws_ready, "bad_ready", 5.0, false);
    let (code, _, stderr, _) = run_supervisor(&req_ready, b"");
    assert_eq!(code, 1);
    assert!(stderr.contains("narwhal-supervisor-error: invalid application readiness handshake"));
    assert!(!ws_ready.path("server-started.marker").exists());

    let ws_disc = TempWorkspace::new("disconnect");
    let req_disc = stage_workspace(&ws_disc, "disconnect_before_ready", 5.0, false);
    let (code, _, stderr, _) = run_supervisor(&req_disc, b"");
    assert_eq!(code, 1);
    assert!(
        stderr.contains("narwhal-supervisor-error: application host disconnected before readiness")
    );
    assert!(!ws_disc.path("server-started.marker").exists());

    let ws_to = TempWorkspace::new("timeout");
    let req_to = stage_workspace(&ws_to, "timeout", 0.25, false);
    let (code, _, stderr, _) = run_supervisor(&req_to, b"");
    assert_eq!(code, 1);
    assert!(stderr.contains(
        "narwhal-supervisor-error: application readiness timed out; check Main's bootstrap hook and UI readiness"
    ));
    assert!(!ws_to.path("server-started.marker").exists());
}

#[test]
fn subprocess_lifetime_revocation_and_oversized_stdin_bounded() {
    // Lifetime close triggers clean read_session_closed_relaunch_session exit 0.
    let ws_rev = TempWorkspace::new("revoke");
    ws_rev.write("server-hold.txt", b"1");
    let req_rev = stage_workspace(&ws_rev, "revoke_lifetime_after_ready", 5.0, false);
    let (code, _, stderr, _) = run_supervisor(&req_rev, b"");
    assert_eq!(code, 0, "stderr={stderr}");
    assert!(stderr.contains("narwhal automation: read_session_closed_relaunch_session"));

    // Non-empty lifetime byte is refused.
    let ws_byte = TempWorkspace::new("life_byte");
    let req_byte = stage_workspace(&ws_byte, "invalid_lifetime_byte", 5.0, false);
    let (code, _, stderr, _) = run_supervisor(&req_byte, b"");
    assert_eq!(code, 1, "stderr={stderr}");
    assert!(stderr.contains("narwhal-supervisor-error: invalid host lifetime signal"));

    // Client input exceeding MAX_PENDING (65536) during startup fails closed before server spawn.
    let ws_ovf = TempWorkspace::new("overflow");
    let req_ovf = stage_workspace(&ws_ovf, "timeout", 2.0, false);
    let oversized = vec![b'a'; 65_537];
    let (code, _, stderr, _) = run_supervisor(&req_ovf, &oversized);
    assert_eq!(code, 1, "stderr={stderr}");
    assert!(
        stderr.contains(
            "narwhal-supervisor-error: client input exceeded bounded startup/relay queue"
        )
    );
    assert!(!ws_ovf.path("server-started.marker").exists());
}

#[test]
fn subprocess_missing_or_malformed_request_fails_closed() {
    let out = Command::new(SUPERVISOR_BIN)
        .arg("--windows-mcp-supervisor")
        .arg("--request-file")
        .arg("Z:\\nonexistent\\missing_request.json")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("narwhal-supervisor-error: invalid launch plan request")
    );
}

#[test]
fn subprocess_immediate_stdin_eof_after_request_drains_reply() {
    let ws = TempWorkspace::new("eof_after_req");
    let req_path = stage_workspace(&ws, "valid", 5.0, false);
    let (code, stdout, stderr, _elapsed) =
        run_supervisor_with_options(&req_path, b"{\"ping\":1}\n", true);
    assert_eq!(code, 0, "stderr={stderr}");
    assert_eq!(stdout, b"{\"pong\":true}\n");
}
