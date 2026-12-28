//! Frame-timing log for performance measurement (OURS). Off unless the environment
//! variable `NW_FRAME_LOG` is set; then each [`span`] prints `[tag] t=<ms> dur=<ms>`
//! to stderr when it ends (`t`: milliseconds since the first span).

use std::sync::OnceLock;
use std::time::Instant;

fn start() -> Option<Instant> {
    static START: OnceLock<Option<Instant>> = OnceLock::new();
    *START.get_or_init(|| std::env::var_os("NW_FRAME_LOG").map(|_| Instant::now()))
}

/// Times a scope while the log is on (a no-op otherwise).
pub struct Span {
    tag: &'static str,
    begun: Option<Instant>,
}

pub fn span(tag: &'static str) -> Span {
    Span {
        tag,
        begun: start().map(|_| Instant::now()),
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        if let (Some(b), Some(s)) = (self.begun, start()) {
            let now = Instant::now();
            // Spans on the display worker are marked (`[w|tag]`): the event loop's are bare.
            let worker = std::thread::current().name() == Some("display-build");
            eprintln!(
                "[{}{}] t={:.1} dur={:.3}",
                if worker { "w|" } else { "" },
                self.tag,
                now.duration_since(s).as_secs_f64() * 1e3,
                now.duration_since(b).as_secs_f64() * 1e3
            );
        }
    }
}

/// Prints `[tag] t=<ms> n=<counts>` while the log is on: a frame's deterministic work
/// counts (what it laid out, wrote and drew), which a busy machine's timings hide.
pub fn counts(tag: &'static str, counts: &[(&str, usize)]) {
    if let Some(s) = start() {
        let list: Vec<String> = counts.iter().map(|(k, v)| format!("{k}={v}")).collect();
        eprintln!(
            "[{tag}] t={:.1} {}",
            Instant::now().duration_since(s).as_secs_f64() * 1e3,
            list.join(" ")
        );
    }
}
