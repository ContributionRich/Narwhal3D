//! `--serve` keeps one contained worker across requests, and still ends it on every failure.
#![cfg(unix)]
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

struct Served {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

fn serve(extra: &[&str], script: &str) -> Served {
    let mut child = Command::new(env!("CARGO_BIN_EXE_narwhal-converter-supervisor"))
        .args(["--serve", "--timeout-ms", "1500", "--memory-mib", "512"])
        .args(extra)
        .args(["--env", "MARK=kept", "--", "/bin/sh", "-c", script])
        .env("LEAK", "parent-secret")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("supervisor starts");
    let input = child.stdin.take();
    let output = BufReader::new(child.stdout.take().unwrap());
    Served {
        child,
        input,
        output,
    }
}

impl Served {
    fn ask(&mut self, line: &str) -> Value {
        let input = self.input.as_mut().unwrap();
        let _ = input.write_all(format!("{line}\n").as_bytes());
        let _ = input.flush();
        self.next()
    }

    fn next(&mut self) -> Value {
        let mut text = String::new();
        self.output.read_line(&mut text).unwrap();
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    fn ended(&mut self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self.child.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }
}

fn reply(value: &Value) -> &str {
    value["reply"]
        .as_str()
        .unwrap_or_else(|| panic!("no reply: {value}"))
}

fn alive(pid: &str) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
        && !std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .unwrap_or_default()
            .contains(") Z ")
}

const ECHO: &str =
    r#"while read -r line; do echo "$$ $line $MARK ${LEAK:-none} $(ulimit -v)"; done"#;

#[test]
fn one_contained_worker_answers_many_requests() {
    let mut served = serve(&[], ECHO);
    let first = served.ask("a");
    let second = served.ask("b");
    let (a, b) = (reply(&first), reply(&second));
    let pid = a.split(' ').next().unwrap().to_owned();
    assert_eq!(a, format!("{pid} a kept none {}", 512 * 1024));
    assert_eq!(b, format!("{pid} b kept none {}", 512 * 1024));
    assert_eq!(first["last"], false);
    // Closing our stdin revokes the lease: the worker group dies with the supervisor.
    served.input.take();
    assert!(served.ended());
    assert!(!alive(&pid));
}

#[test]
fn every_request_has_the_deadline_and_a_timeout_ends_the_worker() {
    let mut served = serve(&[], r#"read -r line; echo "$$"; read -r line; sleep 30"#);
    let pid = reply(&served.ask("fast")).to_owned();
    let started = Instant::now();
    let failure = served.ask("slow");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(failure["timed_out"], true, "{failure}");
    assert!(failure["error"].as_str().unwrap().contains("timed out"));
    assert!(served.ended());
    assert!(!alive(&pid));
}

#[test]
fn a_crash_is_reported_with_its_reason_and_ends_service() {
    let mut served = serve(&[], r#"read -r line; echo "dying: $line" >&2; exit 3"#);
    let failure = served.ask("x");
    assert!(failure.get("reply").is_none(), "{failure}");
    assert_eq!(failure["returncode"], 3);
    assert!(failure["stderr"].as_str().unwrap().contains("dying: x"));
    assert!(served.ended());
}

#[test]
fn unsolicited_or_oversized_replies_end_the_worker() {
    let mut served = serve(
        &[],
        r#"read -r line; echo one; echo extra; read -r line; echo late"#,
    );
    assert_eq!(reply(&served.ask("a")), "one");
    std::thread::sleep(Duration::from_millis(100));
    let failure = served.ask("b");
    assert!(
        failure["error"].as_str().unwrap().contains("unsolicited"),
        "{failure}"
    );
    assert!(served.ended());
    let mut served = serve(
        &["--max-output", "8"],
        r#"read -r line; echo 0123456789abcdef"#,
    );
    let failure = served.ask("a");
    assert!(
        failure["error"]
            .as_str()
            .unwrap()
            .contains("invalid worker reply"),
        "{failure}"
    );
    assert!(served.ended());
}

#[test]
fn the_worker_is_recycled_after_max_requests() {
    let mut served = serve(&["--max-requests", "2"], ECHO);
    let pid = reply(&served.ask("a"))
        .split(' ')
        .next()
        .unwrap()
        .to_owned();
    assert_eq!(served.ask("b")["last"], true);
    assert!(served.ended());
    assert!(!alive(&pid));
}
