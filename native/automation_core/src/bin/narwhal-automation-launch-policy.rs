//! Bounded launch-policy helper: `narwhal-automation-launch-policy mcp-static-logs`.
//!
//! One persistent process per launched server. Reads the server's stderr
//! bytes on stdin in bounded chunks and writes only the exact static status
//! lines produced by [`McpStaticLogs`] to stdout, flushing after each chunk.
//! No other arguments, payloads, files or environment are consulted, and no
//! input bytes are ever echoed to stderr.

use narwhal_automation::mcp_static_logs::McpStaticLogs;
use std::io::{Read, Write};

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 2 || args[1] != "mcp-static-logs" {
        eprintln!("narwhal automation: launch-policy usage: mcp-static-logs");
        return 2;
    }
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let mut filter = McpStaticLogs::new();
    let mut chunk = [0u8; 4096];
    loop {
        match input.read(&mut chunk) {
            Ok(0) => return 0,
            Ok(count) => {
                filter.feed(&chunk[..count]);
                let drained = filter.take_output();
                if !drained.is_empty() && output.write_all(drained.as_bytes()).is_err() {
                    return 1;
                }
                if output.flush().is_err() {
                    return 1;
                }
            }
            Err(_) => return 1,
        }
    }
}
