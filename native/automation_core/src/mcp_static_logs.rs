/// Bounded line assembly; emit ONLY exact static status lines, once each.
/// Production consumer: the `narwhal-automation-launch-policy mcp-static-logs`
/// binary (`src/bin/narwhal-automation-launch-policy.rs`), spawned once per
/// launched server by `scripts/narwhal_mcp.py` on both Linux and Windows.
/// Feeds chunks of bytes and outputs only the 4 SAFE_LOGS messages,
/// each at most once, discarding lines > 256 bytes.

use std::collections::HashSet;

const SAFE_LOGS: &[&str] = &[
    "narwhal automation: document_changed_relaunch_session",
    "narwhal automation: read_session_closed_relaunch_session",
    "narwhal automation: initialization_timeout",
    "narwhal automation: initialization_failed",
];

/// A bounded streaming log filter that only passes through exact static
/// status lines from a fixed set, each at most once. Lines longer than
/// 256 bytes cause all subsequent bytes to be dropped until the next newline.
#[derive(Debug, Default)]
pub struct McpStaticLogs {
    pending: Vec<u8>,
    dropping: bool,
    seen: HashSet<String>,
    output: String,
}

impl McpStaticLogs {
    pub fn new() -> Self {
        McpStaticLogs {
            pending: Vec::new(),
            dropping: false,
            seen: HashSet::new(),
            output: String::new(),
        }
    }

    /// Feed a chunk of bytes into the filter. May produce output lines.
    pub fn feed(&mut self, chunk: &[u8]) {
        for &byte in chunk {
            if byte == 10 {
                // newline
                if !self.dropping {
                    if let Ok(text) = std::str::from_utf8(&self.pending) {
                        if SAFE_LOGS.iter().any(|&s| s == text) && !self.seen.contains(text) {
                            self.seen.insert(text.to_owned());
                            self.output.push_str(text);
                            self.output.push('\n');
                        }
                    }
                }
                self.pending.clear();
                self.dropping = false;
            } else if !self.dropping {
                if self.pending.len() < 256 {
                    self.pending.push(byte);
                } else {
                    self.pending.clear();
                    self.dropping = true;
                }
            }
        }
    }

    /// Return the accumulated output since construction/last reset.
    pub fn get_output(&self) -> &str {
        &self.output
    }

    /// Drain and return output produced since the last drain. The streaming
    /// launch-policy binary uses this after every chunk so retained output
    /// stays bounded by the (at most four, once-only) emitted lines.
    pub fn take_output(&mut self) -> String {
        std::mem::take(&mut self.output)
    }

    /// Return the current pending buffer length (should never exceed 256).
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Reset internal state, discarding any pending/accumulated output.
    pub fn reset(&mut self) {
        self.pending.clear();
        self.dropping = false;
        self.seen.clear();
        self.output.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_filtering() {
        let mut log = McpStaticLogs::new();
        let safe = "narwhal automation: initialization_failed";
        log.feed(b"API_KEY=private\n");
        log.feed(safe.as_bytes());
        log.feed(b"\n");
        assert_eq!(log.get_output(), format!("{}\n", safe));
        assert!(log.pending_len() <= 256);
    }

    #[test]
    fn test_no_echo_private_payload() {
        let mut log = McpStaticLogs::new();
        let safe = "narwhal automation: initialization_failed";
        // Chunk 1: private key line + 10000 x's + newline (should be dropped)
        log.feed(b"API_KEY=private\n");
        log.feed(&[b'x'; 10000]);
        log.feed(b"\n");
        // Chunk 2: safe line with private payload appended + first 10 chars of safe (should NOT emit)
        let msg2 = format!("{} with private payload\n", safe);
        log.feed(msg2.as_bytes());
        // Chunk 3: safe[10:] + newline + safe + newline (should emit initialization_failed once)
        let part3 = format!("{}\n{}\n", &safe[10..], safe);
        log.feed(part3.as_bytes());
        assert_eq!(log.get_output(), format!("{}\n", safe));
        assert!(log.pending_len() <= 256);
    }

    #[test]
    fn test_all_safe_logs_once() {
        let mut log = McpStaticLogs::new();
        for line in SAFE_LOGS {
            log.feed(line.as_bytes());
            log.feed(b"\n");
        }
        // Second round: should emit nothing new
        for line in SAFE_LOGS {
            log.feed(line.as_bytes());
            log.feed(b"\n");
        }
        let mut expected = String::new();
        for line in SAFE_LOGS {
            expected.push_str(line);
            expected.push('\n');
        }
        assert_eq!(log.get_output(), expected);
    }

    #[test]
    fn test_line_too_long_gets_dropped() {
        let mut log = McpStaticLogs::new();
        // 300-byte line followed by safe line
        let long_line: Vec<u8> = (0..300).map(|_| b'x').collect();
        log.feed(&long_line[..]);
        log.feed(b"\n");
        log.feed("narwhal automation: initialization_failed".as_bytes());
        log.feed(b"\n");
        assert_eq!(log.get_output(), format!("{}\n", "narwhal automation: initialization_failed"));
        assert!(log.pending_len() <= 256);
    }
}