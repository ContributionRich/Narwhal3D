//! The application side of one persistent supervised worker (BH-0016, exact Cap).
//!
//! `narwhal-converter-supervisor --serve` contains the worker for its whole life and bounds
//! every request; this keeps at most one such supervisor, serializes requests to it, and
//! starts a fresh one after any failure, refusal, deadline or recycle. Closing its stdin
//! (also what ends this process does) revokes the lease: the supervisor then kills the
//! worker's whole group. There is no in-process path and no one-shot substitute.
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

/// A persistent worker serves at most this many requests before it is recycled.
const MAX_REQUESTS: u32 = 64;
const MAX_REPLY: usize = 4096;
const STDERR_TAIL: usize = 4096;
/// The supervisor enforces the deadline; this only bounds a supervisor that hangs itself.
const SUPERVISOR_GRACE: Duration = Duration::from_secs(10);

#[derive(Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Contained {
    supervisor: String,
    timeout_ms: u64,
    memory_mib: u64,
    environment: BTreeMap<String, String>,
    command: Vec<String>,
}

static LEASE: Mutex<Option<Lease>> = Mutex::new(None);

struct Lease {
    contained: Contained,
    child: Child,
    requests: Option<ChildStdin>,
    replies: Receiver<Vec<u8>>,
    stderr: Arc<Mutex<Vec<u8>>>,
}
impl Lease {
    fn start(contained: &Contained) -> Result<Self, String> {
        let mut command = Command::new(&contained.supervisor);
        command.args(["--serve", "--max-requests", &MAX_REQUESTS.to_string()]);
        command.args(["--timeout-ms", &contained.timeout_ms.to_string()]);
        command.args(["--memory-mib", &contained.memory_mib.to_string()]);
        command.args(["--max-output", &MAX_REPLY.to_string()]);
        for (name, value) in &contained.environment {
            command.args(["--env", &format!("{name}={value}")]);
        }
        let mut child = command
            .arg("--")
            .args(&contained.command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cap_supervisor_failed: {e}"))?;
        let (sender, replies) = mpsc::channel();
        let mut output = BufReader::new(child.stdout.take().expect("piped stdout"));
        thread::spawn(move || {
            loop {
                let mut line = Vec::new();
                match output.read_until(b'\n', &mut line) {
                    Ok(size) if size > 0 && sender.send(line).is_ok() => {}
                    _ => break,
                }
            }
        });
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let (tail, mut errors) = (stderr.clone(), child.stderr.take().expect("piped stderr"));
        thread::spawn(move || {
            let mut chunk = [0; 4096];
            while let Ok(size @ 1..) = errors.read(&mut chunk) {
                let Ok(mut tail) = tail.lock() else { break };
                tail.extend(&chunk[..size]);
                let extra = tail.len().saturating_sub(STDERR_TAIL);
                tail.drain(..extra);
            }
        });
        Ok(Self {
            contained: contained.clone(),
            requests: child.stdin.take(),
            child,
            replies,
            stderr,
        })
    }

    /// Ok(reusable) when the worker accepted `request`.
    fn call(&mut self, request: &str) -> Result<bool, String> {
        if request.contains('\n') {
            return Err("cap_request_path".into());
        }
        if let Some(requests) = &mut self.requests {
            // A failed write is explained by the terminal report (or EOF) read below.
            let _ = requests
                .write_all(format!("{request}\n").as_bytes())
                .and_then(|()| requests.flush());
        }
        let limit = Duration::from_millis(self.contained.timeout_ms) + SUPERVISOR_GRACE;
        match self.replies.recv_timeout(limit) {
            Ok(line) => verdict(&line),
            Err(RecvTimeoutError::Timeout) => {
                let _ = self.child.kill();
                Err("cap_supervisor_timeout".into())
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = self.child.wait();
                // The drain thread may still be storing the supervisor's last words.
                thread::sleep(Duration::from_millis(20));
                let tail = self
                    .stderr
                    .lock()
                    .map(|tail| tail.clone())
                    .unwrap_or_default();
                let tail = String::from_utf8_lossy(&tail).into_owned();
                Err(format!("cap_supervisor_failed: {}", tail.trim()))
            }
        }
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.requests = None;
        let until = Instant::now() + Duration::from_secs(5);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < until {
            thread::sleep(Duration::from_millis(2));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One supervisor line: the worker's reply, or the terminal report of a dead worker.
fn verdict(line: &[u8]) -> Result<bool, String> {
    let invalid = || "cap_supervisor_report_invalid".to_owned();
    let packet: Value = serde_json::from_slice(line).map_err(|_| invalid())?;
    if !packet.is_object() {
        return Err(invalid());
    }
    let Some(reply) = packet.get("reply") else {
        if packet["timed_out"] == true {
            return Err("cap_timeout".into());
        }
        let why = ["error", "stderr"].map(|key| packet[key].as_str().unwrap_or("").trim());
        let why = why.into_iter().find(|text| !text.is_empty());
        return Err(format!(
            "cap_worker_refused: {}",
            why.unwrap_or("no reason")
        ));
    };
    let reply: Value = reply
        .as_str()
        .and_then(|text| serde_json::from_str(text).ok())
        .ok_or_else(invalid)?;
    let last = packet["last"].as_bool().ok_or_else(invalid)?;
    match reply["ok"].as_bool() {
        Some(true) => Ok(!last),
        Some(false) => Err(format!(
            "cap_worker_refused: {}",
            reply["error"].as_str().unwrap_or("no reason")
        )),
        None => Err(invalid()),
    }
}

/// Run one request in the leased worker for exactly `contained`. Requests are serialized;
/// the lease survives only a success, so nothing later ever runs in a worker that refused.
pub(crate) fn request(contained: &Contained, request: &str) -> Result<(), String> {
    request_in(&LEASE, contained, request)
}
/// Run one request directory in the leased supervised worker (the Rust entry other native
/// hosts use: the same supervisor, containment and lease as the Python `cap_worker`).
pub fn run_leased(
    supervisor: &str,
    timeout_ms: u64,
    memory_mib: u64,
    environment: BTreeMap<String, String>,
    command: Vec<String>,
    request: &str,
) -> Result<(), String> {
    let contained = Contained {
        supervisor: supervisor.to_owned(),
        timeout_ms,
        memory_mib,
        environment,
        command,
    };
    request_in(&LEASE, &contained, request)
}
/// The idle leased supervisor's process id, if one is kept.
pub(crate) fn process() -> Option<u32> {
    let slot = LEASE.lock().ok()?;
    slot.as_ref().map(|lease| lease.child.id())
}
fn request_in(
    slot: &Mutex<Option<Lease>>,
    contained: &Contained,
    request: &str,
) -> Result<(), String> {
    let mut slot = slot.lock().map_err(|_| "cap_supervisor_poisoned")?;
    let usable = |lease: &mut Lease| {
        lease.contained == *contained && matches!(lease.child.try_wait(), Ok(None))
    };
    if !slot.as_mut().is_some_and(usable) {
        *slot = None; // ends the old supervisor before its replacement starts
        *slot = Some(Lease::start(contained)?);
    }
    let mut lease = slot.take().expect("a lease was just ensured");
    if lease.call(request)? {
        *slot = Some(lease);
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A shell stand-in for the supervisor: `body` sees each request line as $line.
    fn fake(name: &str, body: &str) -> Contained {
        let path = std::env::temp_dir().join(format!("nw-lease-{name}-{}", std::process::id()));
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Contained {
            supervisor: path.to_str().unwrap().into(),
            timeout_ms: 1000,
            memory_mib: 64,
            environment: [("A".into(), "b c".into())].into(),
            command: vec!["worker".into()],
        }
    }
    fn pid(slot: &Mutex<Option<Lease>>) -> Option<u32> {
        slot.lock().unwrap().as_ref().map(|lease| lease.child.id())
    }
    const OK: &str = r#"printf '{"reply":"{\\"ok\\":true}","last":false}\n'"#;

    #[test]
    fn one_supervisor_is_reused_until_a_refusal_or_another_containment() {
        let slot = Mutex::new(None);
        let refuse =
            r#"printf '{"reply":"{\\"ok\\":false,\\"error\\":\\"bad shape\\"}","last":false}\n'"#;
        let contained = fake(
            "reuse",
            &format!("while read -r line; do case $line in bad) {refuse};; *) {OK};; esac; done"),
        );
        request_in(&slot, &contained, "/a").unwrap();
        let first = pid(&slot).unwrap();
        request_in(&slot, &contained, "/b").unwrap();
        assert_eq!(pid(&slot), Some(first));
        assert_eq!(
            request_in(&slot, &contained, "bad"),
            Err("cap_worker_refused: bad shape".into())
        );
        assert_eq!(pid(&slot), None);
        assert!(!std::path::Path::new(&format!("/proc/{first}")).exists());
        request_in(&slot, &contained, "/c").unwrap();
        let second = pid(&slot).unwrap();
        assert_ne!(second, first);
        let mut other = contained.clone();
        other.memory_mib = 65;
        request_in(&slot, &other, "/d").unwrap();
        assert_ne!(pid(&slot), Some(second));
        assert_eq!(
            request_in(&slot, &other, "/d\n/e"),
            Err("cap_request_path".into())
        );
    }

    #[test]
    fn the_containment_is_passed_exactly() {
        let path = std::env::temp_dir().join(format!("nw-lease-argv-{}", std::process::id()));
        let contained = fake(
            "argv",
            &format!(
                "printf '%s|' \"$@\" > '{}'; read -r line; {OK}",
                path.display()
            ),
        );
        request_in(&Mutex::new(None), &contained, "/a").unwrap();
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "--serve|--max-requests|64|--timeout-ms|1000|--memory-mib|64|--max-output|4096|--env|A=b c|--|worker|"
        );
    }

    #[test]
    fn a_recycled_worker_is_never_kept() {
        let slot = Mutex::new(None);
        let last = OK.replace("\"last\":false", "\"last\":true");
        let contained = fake("last", &format!("while read -r line; do {last}; done"));
        request_in(&slot, &contained, "/a").unwrap();
        assert_eq!(pid(&slot), None);
    }

    #[test]
    fn every_failure_is_named() {
        for (name, body, expected) in [
            (
                "dead",
                "echo 'unknown supervisor argument: --serve' >&2; exit 2",
                "cap_supervisor_failed: unknown supervisor argument: --serve",
            ),
            (
                "timeout",
                r#"read -r line; printf '{"error":"x","timed_out":true}\n'"#,
                "cap_timeout",
            ),
            (
                "stderr",
                r#"read -r line; printf '{"error":null,"timed_out":false,"stderr":"MemoryError\\n"}\n'"#,
                "cap_worker_refused: MemoryError",
            ),
            (
                "text",
                "read -r line; echo hello",
                "cap_supervisor_report_invalid",
            ),
            (
                "null",
                r#"read -r line; printf '{"reply":"{}","last":false}\n'"#,
                "cap_supervisor_report_invalid",
            ),
        ] {
            let slot = Mutex::new(None);
            let result = request_in(&slot, &fake(name, body), "/a");
            assert_eq!(result, Err(expected.to_owned()), "{name}");
            assert_eq!(pid(&slot), None, "{name}");
        }
        let mut missing = fake("missing", "");
        missing.supervisor = "/nonexistent/supervisor".into();
        let error = request_in(&Mutex::new(None), &missing, "/a").unwrap_err();
        assert!(error.starts_with("cap_supervisor_failed: "), "{error}");
    }
}
