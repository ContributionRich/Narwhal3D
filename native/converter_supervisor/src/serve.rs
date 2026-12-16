//! `--serve`: one contained worker that answers many requests (BH-0016).
//!
//! The worker gets exactly the containment of a one-shot run (cleared environment, own
//! process group / job object, address-space limit) for its whole life. Each request is
//! bounded by the same per-request deadline; a timeout, a worker death, an oversized or
//! non-UTF-8 reply, or the owner closing our stdin kills the whole group and ends this
//! supervisor, so the owner must start a fresh worker. After `--max-requests` replies the
//! worker is recycled the same way, bounding any state a worker accumulates.
//!
//! Protocol (one line each, owner <-> supervisor):
//! * owner writes one request line (at most `MAX_REQUEST` bytes), forwarded verbatim;
//! * supervisor answers `{"reply": "<worker line>", "last": bool}` or, terminally,
//!   `{"error": "...", "timed_out": bool, "returncode": n|null, "stderr": "..."}`.
use super::{configure_command, exit_outcome, lossy_tail, worker_command, Config, PlatformGuard};
use serde::Serialize;
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;

pub(crate) const MAX_REQUEST: usize = 64 * 1024;

#[derive(Serialize)]
struct Reply<'a> {
    reply: &'a str,
    last: bool,
}

#[derive(Serialize)]
struct Failure {
    error: Option<String>,
    timed_out: bool,
    returncode: Option<i32>,
    stderr: String,
}

/// Read one `\n`-terminated line of at most `limit` bytes (newline excluded).
/// `Ok(None)` is a clean EOF before any byte; a longer line is an error.
pub(crate) fn read_bounded_line(
    input: &mut impl BufRead,
    limit: usize,
) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unterminated line",
                ))
            };
        }
        let (take, done) = match available.iter().position(|byte| *byte == b'\n') {
            Some(index) => (index, true),
            None => (available.len(), false),
        };
        if line.len() + take > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "line exceeds limit",
            ));
        }
        line.extend_from_slice(&available[..take]);
        input.consume(take + usize::from(done));
        if done {
            return Ok(Some(line));
        }
    }
}

fn emit(value: &impl Serialize) -> bool {
    let Ok(mut json) = serde_json::to_string(value) else {
        return false;
    };
    json.push('\n');
    let mut out = io::stdout().lock();
    out.write_all(json.as_bytes()).is_ok() && out.flush().is_ok()
}

fn stderr_tail(buffer: &Mutex<VecDeque<u8>>, limit: usize) -> String {
    let bytes: Vec<u8> = buffer
        .lock()
        .map(|tail| tail.iter().copied().collect())
        .unwrap_or_default();
    lossy_tail(&bytes, limit)
}

fn fail(
    child: &mut Child,
    guard: &PlatformGuard,
    config: &Config,
    error: Option<String>,
    timed_out: bool,
    stderr: &Mutex<VecDeque<u8>>,
) {
    guard.terminate();
    let _ = child.kill();
    let status = child.wait().ok();
    #[cfg(unix)]
    let signal = status.and_then(|status| std::os::unix::process::ExitStatusExt::signal(&status));
    #[cfg(not(unix))]
    let signal: Option<i32> = None;
    let code = status.and_then(|status| status.code());
    let (returncode, reason) = exit_outcome(code, signal, timed_out, false, config.timeout);
    // Let the drain thread collect the dead worker's last words before we report.
    thread::sleep(std::time::Duration::from_millis(20));
    let _ = emit(&Failure {
        error: error.or(reason),
        timed_out,
        returncode: status.map(|_| returncode),
        stderr: stderr_tail(stderr, config.max_output),
    });
}

pub(crate) fn run(config: Config) {
    let mut command = match worker_command(&config) {
        Ok(command) => command,
        Err(error) => {
            let _ = emit(&Failure {
                error: Some(error),
                timed_out: false,
                returncode: None,
                stderr: String::new(),
            });
            return;
        }
    };
    command
        .env_clear()
        .envs(config.environment.iter().cloned())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_command(&mut command, config.memory_mib);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = emit(&Failure {
                error: Some(format!("could not start converter: {error}")),
                timed_out: false,
                returncode: None,
                stderr: String::new(),
            });
            return;
        }
    };
    let guard = match PlatformGuard::attach(&child, config.memory_mib) {
        Ok(guard) => guard,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = emit(&Failure {
                error: Some(format!("could not contain converter process: {error}")),
                timed_out: false,
                returncode: None,
                stderr: String::new(),
            });
            return;
        }
    };
    let mut worker_in = child.stdin.take().expect("piped stdin");
    let worker_out = child.stdout.take().expect("piped stdout");
    let worker_err = child.stderr.take().expect("piped stderr");
    let limit = config.max_output;
    let tail = Arc::new(Mutex::new(VecDeque::with_capacity(limit)));
    {
        let tail = Arc::clone(&tail);
        thread::spawn(move || {
            let mut input = worker_err;
            let mut chunk = [0u8; 8192];
            while let Ok(count) = input.read(&mut chunk) {
                if count == 0 {
                    break;
                }
                if let Ok(mut tail) = tail.lock() {
                    for byte in &chunk[..count] {
                        if tail.len() == limit {
                            tail.pop_front();
                        }
                        tail.push_back(*byte);
                    }
                }
            }
        });
    }
    let (reply_tx, replies) = mpsc::channel::<Result<Vec<u8>, String>>();
    thread::spawn(move || {
        let mut input = BufReader::new(worker_out);
        loop {
            match read_bounded_line(&mut input, limit) {
                Ok(Some(line)) => {
                    if reply_tx.send(Ok(line)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = reply_tx.send(Err(format!("invalid worker reply: {error}")));
                    break;
                }
            }
        }
    });
    let (request_tx, requests) = mpsc::channel::<Result<Vec<u8>, String>>();
    thread::spawn(move || {
        let mut input = BufReader::new(io::stdin());
        loop {
            match read_bounded_line(&mut input, MAX_REQUEST) {
                Ok(Some(line)) => {
                    if request_tx.send(Ok(line)).is_err() {
                        break;
                    }
                }
                // Owner EOF / death: the lease is revoked.
                Ok(None) => break,
                Err(error) => {
                    let _ = request_tx.send(Err(format!("invalid request: {error}")));
                    break;
                }
            }
        }
    });
    let mut served = 0u64;
    loop {
        let request = match requests.recv() {
            Ok(Ok(request)) => request,
            Ok(Err(error)) => return fail(&mut child, &guard, &config, Some(error), false, &tail),
            Err(_) => {
                guard.terminate();
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        };
        // A reply nobody asked for is a protocol violation, never a later answer.
        if !matches!(replies.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            return fail(
                &mut child,
                &guard,
                &config,
                Some("worker wrote an unsolicited reply".to_owned()),
                false,
                &tail,
            );
        }
        if let Ok(mut tail) = tail.lock() {
            tail.clear();
        }
        let mut framed = request;
        framed.push(b'\n');
        if worker_in
            .write_all(&framed)
            .and_then(|()| worker_in.flush())
            .is_err()
        {
            return fail(&mut child, &guard, &config, None, false, &tail);
        }
        match replies.recv_timeout(config.timeout) {
            Ok(Ok(line)) => {
                let Ok(text) = String::from_utf8(line) else {
                    return fail(
                        &mut child,
                        &guard,
                        &config,
                        Some("worker reply is not UTF-8".to_owned()),
                        false,
                        &tail,
                    );
                };
                served += 1;
                let last = served >= config.max_requests;
                if !emit(&Reply { reply: &text, last }) || last {
                    guard.terminate();
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
            }
            Ok(Err(error)) => return fail(&mut child, &guard, &config, Some(error), false, &tail),
            Err(RecvTimeoutError::Timeout) => {
                return fail(&mut child, &guard, &config, None, true, &tail)
            }
            Err(RecvTimeoutError::Disconnected) => {
                return fail(&mut child, &guard, &config, None, false, &tail)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::read_bounded_line;
    use std::io::BufReader;

    #[test]
    fn bounded_lines_split_and_refuse_oversize() {
        let mut input = BufReader::with_capacity(4, &b"ab\ncdef\n"[..]);
        assert_eq!(read_bounded_line(&mut input, 4).unwrap().unwrap(), b"ab");
        assert_eq!(read_bounded_line(&mut input, 4).unwrap().unwrap(), b"cdef");
        assert!(read_bounded_line(&mut input, 4).unwrap().is_none());
        let mut input = BufReader::new(&b"abcdef\n"[..]);
        assert!(read_bounded_line(&mut input, 4).is_err());
        let mut input = BufReader::new(&b"abc"[..]);
        assert!(read_bounded_line(&mut input, 4).is_err());
    }
}
