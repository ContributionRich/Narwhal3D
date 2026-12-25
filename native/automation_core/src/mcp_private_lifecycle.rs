// SPDX-License-Identifier: GPL-3.0-or-later
//! OURS: MCP owned-child reaping and private-configuration retention policy
//! for the trusted stdio launcher (`narwhal-automation --mcp-launch`; the Python launcher is deleted).
//!
//! Rust owns the retention decision state for `PrivateConfig` and the bounded
//! phase/escalation decision state machine for `reap_owned`. Python retains
//! only minimal host `Popen` / tempdir handle execution and never embeds a
//! duplicate policy loop, process-group kill, PID janitor, or app-close on MCP
//! disconnect.
//!
//! Wire contract (`--mcp-launch-plan` / `launch-policy mcp-private-lifecycle`):
//! one bounded JSON request on stdin, one JSON reply line on stdout, nothing
//! on stderr. Reply is `{"ok":true,"value":{...}}` (exit 0) or
//! `{"ok":false,"error":"<static>"}` (exit 1).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    path::Path,
    process::Child,
    time::{Duration, Instant},
};

/// CLI flag selecting standalone private-lifecycle planner mode.
pub const CLI_FLAG: &str = "--mcp-private-lifecycle";
/// Maximum request size accepted by the CLI boundary.
pub const MAX_REQUEST: usize = 4 * 1024 * 1024;
/// Maximum number of owned children tracked in a single reap sequence.
pub const MAX_CHILDREN: usize = 64;
/// Shared deadline budget per reaping phase (exact 2 seconds).
pub const PHASE_TIMEOUT_NS: u64 = 2_000_000_000;

pub const ERR_INVALID_REQUEST: &str = "invalid launch plan request";
pub const ERR_UNREAPED_CHILD: &str = "owned child did not exit after bounded kill";
pub const ERR_PRIVATE_DIR_CLEANUP: &str = "failed to remove private configuration directory";

/// Observed state of the private visible application handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppLifecycleState {
    Absent,
    Running,
    Exited,
}

/// Retention decision for a private configuration directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetentionAction {
    DeleteUnused,
    RetainAmbiguousSpawn,
    RetainLiveApp,
    WaitAndDeleteExitedApp,
}

/// Explicit retention plan returned to the host wrapper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionPlan {
    pub action: RetentionAction,
    pub retain: bool,
    pub wait_app: bool,
    pub delete_dir: bool,
    pub signal_app: bool,
}

/// Decide whether to retain or delete a private configuration directory.
///
/// Unused config is deleted. Ambiguous attempted spawn (`launch_attempted = true`
/// with absent handle) or a live visible application (`Running`) retains config
/// and never signals that app for cleanup (`signal_app` is always `false`).
pub fn plan_private_config(launch_attempted: bool, app_state: AppLifecycleState) -> RetentionPlan {
    match app_state {
        AppLifecycleState::Absent => {
            if launch_attempted {
                RetentionPlan {
                    action: RetentionAction::RetainAmbiguousSpawn,
                    retain: true,
                    wait_app: false,
                    delete_dir: false,
                    signal_app: false,
                }
            } else {
                RetentionPlan {
                    action: RetentionAction::DeleteUnused,
                    retain: false,
                    wait_app: false,
                    delete_dir: true,
                    signal_app: false,
                }
            }
        }
        AppLifecycleState::Running => RetentionPlan {
            action: RetentionAction::RetainLiveApp,
            retain: true,
            wait_app: false,
            delete_dir: false,
            signal_app: false,
        },
        AppLifecycleState::Exited => RetentionPlan {
            action: RetentionAction::WaitAndDeleteExitedApp,
            retain: false,
            wait_app: true,
            delete_dir: true,
            signal_app: false,
        },
    }
}

/// Execute filesystem cleanup/retention for `path` according to `plan_private_config`.
pub fn apply_private_config_retention(
    path: &Path,
    launch_attempted: bool,
    app_state: AppLifecycleState,
) -> Result<RetentionPlan, &'static str> {
    let plan = plan_private_config(launch_attempted, app_state);
    if plan.delete_dir && path.exists() {
        std::fs::remove_dir_all(path).map_err(|_| ERR_PRIVATE_DIR_CLEANUP)?;
    }
    Ok(plan)
}

/// Reaping phase in the bounded terminate -> kill -> final-wait engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReapPhase {
    AfterTerminate,
    WaitTerminate,
    WaitFinal,
}

/// Outcome of a single host `child.wait(timeout)` call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitOutcome {
    Exited,
    Timeout,
}

/// Serialized state carried between bounded reap steps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReapState {
    pub phase: ReapPhase,
    pub child_count: usize,
    pub alive: Vec<usize>,
    pub cursor: usize,
    pub deadline_ns: u64,
    pub awaiting_wait: bool,
    pub unreaped: bool,
}

/// Single step command emitted by the reap state machine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ReapStep {
    Done,
    TerminateBatch {
        indices: Vec<usize>,
        state: ReapState,
    },
    Wait {
        index: usize,
        timeout: f64,
        state: ReapState,
    },
    Kill {
        index: usize,
        state: ReapState,
    },
}

fn remaining_secs(deadline_ns: u64, now_ns: u64) -> f64 {
    let rem_ns = deadline_ns.saturating_sub(now_ns).min(PHASE_TIMEOUT_NS);
    (rem_ns as f64) / 1_000_000_000.0
}

fn validate_state(state: &ReapState) -> Result<(), &'static str> {
    if state.child_count > MAX_CHILDREN || state.alive.len() > state.child_count {
        return Err(ERR_INVALID_REQUEST);
    }
    let mut prev: Option<usize> = None;
    for &idx in &state.alive {
        if idx >= state.child_count || prev.is_some_and(|p| idx <= p) {
            return Err(ERR_INVALID_REQUEST);
        }
        prev = Some(idx);
    }
    match state.phase {
        ReapPhase::AfterTerminate => {
            if state.alive.is_empty()
                || state.cursor != 0
                || state.awaiting_wait
                || state.unreaped
                || state.deadline_ns != 0
            {
                return Err(ERR_INVALID_REQUEST);
            }
        }
        ReapPhase::WaitTerminate => {
            if state.child_count == 0
                || state.alive.is_empty()
                || state.cursor > state.alive.len()
                || (state.awaiting_wait && state.cursor >= state.alive.len())
            {
                return Err(ERR_INVALID_REQUEST);
            }
        }
        ReapPhase::WaitFinal => {
            if state.child_count == 0
                || state.cursor > state.child_count
                || (state.awaiting_wait && state.cursor >= state.child_count)
            {
                return Err(ERR_INVALID_REQUEST);
            }
        }
    }
    Ok(())
}

/// Initialize the bounded reap state machine from initial `poll() is None` flags.
pub fn reap_init(alive_flags: &[bool], now_ns: u64) -> Result<ReapStep, &'static str> {
    if alive_flags.len() > MAX_CHILDREN {
        return Err(ERR_INVALID_REQUEST);
    }
    let child_count = alive_flags.len();
    if child_count == 0 {
        return Ok(ReapStep::Done);
    }
    let alive: Vec<usize> = alive_flags
        .iter()
        .enumerate()
        .filter_map(|(idx, &is_alive)| is_alive.then_some(idx))
        .collect();
    if !alive.is_empty() {
        let state = ReapState {
            phase: ReapPhase::AfterTerminate,
            child_count,
            alive: alive.clone(),
            cursor: 0,
            deadline_ns: 0,
            awaiting_wait: false,
            unreaped: false,
        };
        return Ok(ReapStep::TerminateBatch {
            indices: alive,
            state,
        });
    }
    let deadline_ns = now_ns.saturating_add(PHASE_TIMEOUT_NS);
    let state = ReapState {
        phase: ReapPhase::WaitFinal,
        child_count,
        alive,
        cursor: 0,
        deadline_ns,
        awaiting_wait: true,
        unreaped: false,
    };
    Ok(ReapStep::Wait {
        index: 0,
        timeout: remaining_secs(deadline_ns, now_ns),
        state,
    })
}

/// Advance the bounded reap state machine by one step.
pub fn reap_step(
    mut state: ReapState,
    outcome: Option<WaitOutcome>,
    now_ns: u64,
) -> Result<ReapStep, &'static str> {
    validate_state(&state)?;
    match state.phase {
        ReapPhase::AfterTerminate => {
            if outcome.is_some() {
                return Err(ERR_INVALID_REQUEST);
            }
            let first_idx = *state.alive.first().ok_or(ERR_INVALID_REQUEST)?;
            state.phase = ReapPhase::WaitTerminate;
            state.deadline_ns = now_ns.saturating_add(PHASE_TIMEOUT_NS);
            state.awaiting_wait = true;
            Ok(ReapStep::Wait {
                index: first_idx,
                timeout: remaining_secs(state.deadline_ns, now_ns),
                state,
            })
        }
        ReapPhase::WaitTerminate => {
            if state.awaiting_wait {
                let outcome = outcome.ok_or(ERR_INVALID_REQUEST)?;
                let current_idx = *state.alive.get(state.cursor).ok_or(ERR_INVALID_REQUEST)?;
                state.cursor += 1;
                if outcome == WaitOutcome::Timeout {
                    state.awaiting_wait = false;
                    return Ok(ReapStep::Kill {
                        index: current_idx,
                        state,
                    });
                }
            } else if outcome.is_some() {
                return Err(ERR_INVALID_REQUEST);
            }
            if let Some(&next_idx) = state.alive.get(state.cursor) {
                state.awaiting_wait = true;
                return Ok(ReapStep::Wait {
                    index: next_idx,
                    timeout: remaining_secs(state.deadline_ns, now_ns),
                    state,
                });
            }
            state.phase = ReapPhase::WaitFinal;
            state.cursor = 0;
            state.deadline_ns = now_ns.saturating_add(PHASE_TIMEOUT_NS);
            state.awaiting_wait = true;
            Ok(ReapStep::Wait {
                index: 0,
                timeout: remaining_secs(state.deadline_ns, now_ns),
                state,
            })
        }
        ReapPhase::WaitFinal => {
            if !state.awaiting_wait {
                return Err(ERR_INVALID_REQUEST);
            }
            let outcome = outcome.ok_or(ERR_INVALID_REQUEST)?;
            if outcome == WaitOutcome::Timeout {
                state.unreaped = true;
            }
            state.cursor += 1;
            if state.cursor < state.child_count {
                state.awaiting_wait = true;
                let index = state.cursor;
                return Ok(ReapStep::Wait {
                    index,
                    timeout: remaining_secs(state.deadline_ns, now_ns),
                    state,
                });
            }
            if state.unreaped {
                return Err(ERR_UNREAPED_CHILD);
            }
            Ok(ReapStep::Done)
        }
    }
}

/// Abstract owned child process handle driven by `reap_with`.
pub trait OwnedChild {
    fn is_alive(&mut self) -> bool;
    fn terminate(&mut self);
    fn wait_timeout(&mut self, timeout: Duration) -> bool;
    fn kill(&mut self);
}

impl OwnedChild for Child {
    fn is_alive(&mut self) -> bool {
        matches!(self.try_wait(), Ok(None))
    }

    fn terminate(&mut self) {
        #[cfg(unix)]
        {
            let pid = self.id();
            if let Ok(pid_i32) = i32::try_from(pid) {
                // SAFETY: sending SIGTERM to an owned child PID checked alive by try_wait.
                let _ = unsafe { libc::kill(pid_i32, libc::SIGTERM) };
            }
        }
        #[cfg(not(unix))]
        {
            // Portable std::process::Child on non-Unix exposes kill() directly.
            let _ = Child::kill(self);
        }
    }

    fn wait_timeout(&mut self, timeout: Duration) -> bool {
        let Some(deadline) = Instant::now().checked_add(timeout) else {
            return false;
        };
        loop {
            match self.try_wait() {
                Ok(Some(_)) => return true,
                Ok(None) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return false;
                    }
                    let slice = deadline
                        .saturating_duration_since(now)
                        .min(Duration::from_millis(10));
                    std::thread::sleep(slice);
                }
                Err(_) => return false,
            }
        }
    }

    fn kill(&mut self) {
        let _ = Child::kill(self);
    }
}

/// Drive `reap_init` + `reap_step` against any slice of owned child handles.
pub fn reap_with<C: OwnedChild>(
    children: &mut [C],
    now_ns: &mut dyn FnMut() -> u64,
) -> Result<(), &'static str> {
    let alive: Vec<bool> = children.iter_mut().map(OwnedChild::is_alive).collect();
    let mut step = reap_init(&alive, now_ns())?;
    loop {
        match step {
            ReapStep::Done => return Ok(()),
            ReapStep::TerminateBatch { indices, state } => {
                for idx in indices {
                    let child = children.get_mut(idx).ok_or(ERR_INVALID_REQUEST)?;
                    child.terminate();
                }
                step = reap_step(state, None, now_ns())?;
            }
            ReapStep::Wait {
                index,
                timeout,
                state,
            } => {
                let child = children.get_mut(index).ok_or(ERR_INVALID_REQUEST)?;
                let exited = child.wait_timeout(Duration::from_secs_f64(timeout.max(0.0)));
                let outcome = if exited {
                    WaitOutcome::Exited
                } else {
                    WaitOutcome::Timeout
                };
                step = reap_step(state, Some(outcome), now_ns())?;
            }
            ReapStep::Kill { index, state } => {
                let child = children.get_mut(index).ok_or(ERR_INVALID_REQUEST)?;
                child.kill();
                step = reap_step(state, None, now_ns())?;
            }
        }
    }
}

/// Reap real `std::process::Child` handles using the monotonic system clock.
pub fn reap_std_children(children: &mut [Child]) -> Result<(), &'static str> {
    let start = Instant::now();
    let mut clock = || {
        let elapsed = start.elapsed().as_nanos();
        u64::try_from(elapsed).unwrap_or(u64::MAX)
    };
    reap_with(children, &mut clock)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrivateConfigRequest {
    op: String,
    launch_attempted: bool,
    app_state: AppLifecycleState,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReapInitRequest {
    op: String,
    phase: String,
    alive: Vec<bool>,
    now_ns: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReapStepRequest {
    op: String,
    phase: String,
    state: ReapState,
    #[serde(default)]
    outcome: Option<WaitOutcome>,
    now_ns: u64,
}

/// Dispatch `private_config_retention` or `reap_owned` RPC requests.
pub fn handle_rpc(op: &str, input: &[u8]) -> Result<Value, &'static str> {
    let text = std::str::from_utf8(input).map_err(|_| ERR_INVALID_REQUEST)?;
    let probe = crate::json::strict_json(text).map_err(|_| ERR_INVALID_REQUEST)?;
    match op {
        "private_config_retention" => {
            let request: PrivateConfigRequest =
                serde_json::from_value(probe).map_err(|_| ERR_INVALID_REQUEST)?;
            if request.op != "private_config_retention" {
                return Err(ERR_INVALID_REQUEST);
            }
            let plan = plan_private_config(request.launch_attempted, request.app_state);
            serde_json::to_value(plan).map_err(|_| ERR_INVALID_REQUEST)
        }
        "reap_owned" => {
            let phase = probe
                .get("phase")
                .and_then(Value::as_str)
                .ok_or(ERR_INVALID_REQUEST)?;
            let step = match phase {
                "init" => {
                    let request: ReapInitRequest =
                        serde_json::from_value(probe).map_err(|_| ERR_INVALID_REQUEST)?;
                    if request.op != "reap_owned" || request.phase != "init" {
                        return Err(ERR_INVALID_REQUEST);
                    }
                    reap_init(&request.alive, request.now_ns)?
                }
                "step" => {
                    let request: ReapStepRequest =
                        serde_json::from_value(probe).map_err(|_| ERR_INVALID_REQUEST)?;
                    if request.op != "reap_owned" || request.phase != "step" {
                        return Err(ERR_INVALID_REQUEST);
                    }
                    reap_step(request.state, request.outcome, request.now_ns)?
                }
                _ => return Err(ERR_INVALID_REQUEST),
            };
            serde_json::to_value(step).map_err(|_| ERR_INVALID_REQUEST)
        }
        _ => Err(ERR_INVALID_REQUEST),
    }
}

fn plan(input: &[u8]) -> Result<Value, &'static str> {
    let text = std::str::from_utf8(input).map_err(|_| ERR_INVALID_REQUEST)?;
    let probe = crate::json::strict_json(text).map_err(|_| ERR_INVALID_REQUEST)?;
    let op = probe
        .get("op")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_REQUEST)?;
    handle_rpc(op, input)
}

/// Standalone CLI for `launch-policy mcp-private-lifecycle`.
pub fn run_cli<R: Read, W: Write>(input: R, mut output: W) -> i32 {
    let mut bytes = Vec::new();
    let read = input.take((MAX_REQUEST + 1) as u64).read_to_end(&mut bytes);
    let reply = match read {
        Ok(_) if bytes.len() <= MAX_REQUEST => match plan(&bytes) {
            Ok(value) => (json!({"ok": true, "value": value}), 0),
            Err(error) => (json!({"ok": false, "error": error}), 1),
        },
        _ => (json!({"ok": false, "error": ERR_INVALID_REQUEST}), 1),
    };
    let mut line = serde_json::to_vec(&reply.0).unwrap_or_default();
    line.push(b'\n');
    if output.write_all(&line).is_err() {
        return 1;
    }
    let _ = output.flush();
    reply.1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let unique = NEXT.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "narwhal-mcp-lifecycle-{}-{tag}-{unique}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct FakeChild {
        exited: bool,
        ignore_terminate: bool,
        stuck_wait: bool,
        terminated: bool,
        killed: bool,
        wait_timeouts: Vec<Duration>,
    }

    impl FakeChild {
        fn normal() -> Self {
            Self {
                exited: false,
                ignore_terminate: false,
                stuck_wait: false,
                terminated: false,
                killed: false,
                wait_timeouts: Vec::new(),
            }
        }
    }

    impl OwnedChild for FakeChild {
        fn is_alive(&mut self) -> bool {
            !self.exited
        }

        fn terminate(&mut self) {
            self.terminated = true;
            if !self.ignore_terminate {
                self.exited = true;
            }
        }

        fn wait_timeout(&mut self, timeout: Duration) -> bool {
            self.wait_timeouts.push(timeout);
            if self.stuck_wait {
                return false;
            }
            self.exited
        }

        fn kill(&mut self) {
            self.killed = true;
            if !self.stuck_wait {
                self.exited = true;
            }
        }
    }

    #[test]
    fn unused_config_is_deleted_and_ambiguous_or_live_app_retains() {
        // Unused config -> deleted.
        let unused = TempDir::new("unused");
        std::fs::write(unused.0.join("preferences.json"), b"{}").unwrap();
        let plan_unused =
            apply_private_config_retention(&unused.0, false, AppLifecycleState::Absent).unwrap();
        assert_eq!(plan_unused.action, RetentionAction::DeleteUnused);
        assert!(!plan_unused.retain);
        assert!(!plan_unused.wait_app);
        assert!(plan_unused.delete_dir);
        assert!(!plan_unused.signal_app);
        assert!(!unused.0.exists());

        // Ambiguous attempted spawn -> retained and never signals app.
        let ambiguous = TempDir::new("ambiguous");
        std::fs::create_dir_all(ambiguous.0.join("data/narwhal3d")).unwrap();
        std::fs::write(ambiguous.0.join("data/narwhal3d/recent.json"), b"[]").unwrap();
        let plan_ambiguous =
            apply_private_config_retention(&ambiguous.0, true, AppLifecycleState::Absent).unwrap();
        assert_eq!(plan_ambiguous.action, RetentionAction::RetainAmbiguousSpawn);
        assert!(plan_ambiguous.retain);
        assert!(!plan_ambiguous.wait_app);
        assert!(!plan_ambiguous.delete_dir);
        assert!(!plan_ambiguous.signal_app);
        assert!(ambiguous.0.join("data/narwhal3d/recent.json").is_file());

        // Live visible application -> retained and never signals app.
        let live = TempDir::new("live");
        std::fs::write(live.0.join("preferences.json"), b"{}").unwrap();
        let plan_live =
            apply_private_config_retention(&live.0, true, AppLifecycleState::Running).unwrap();
        assert_eq!(plan_live.action, RetentionAction::RetainLiveApp);
        assert!(plan_live.retain);
        assert!(!plan_live.wait_app);
        assert!(!plan_live.delete_dir);
        assert!(!plan_live.signal_app);
        assert!(live.0.exists());

        // Already exited app -> waits(0) and deletes directory, never signals.
        let exited = TempDir::new("exited");
        std::fs::write(exited.0.join("preferences.json"), b"{}").unwrap();
        let plan_exited =
            apply_private_config_retention(&exited.0, true, AppLifecycleState::Exited).unwrap();
        assert_eq!(plan_exited.action, RetentionAction::WaitAndDeleteExitedApp);
        assert!(!plan_exited.retain);
        assert!(plan_exited.wait_app);
        assert!(plan_exited.delete_dir);
        assert!(!plan_exited.signal_app);
        assert!(!exited.0.exists());
    }

    #[test]
    fn reap_owned_kill_fallback_and_unowned_untouched() {
        let mut child = FakeChild::normal();
        child.ignore_terminate = true;
        let other = FakeChild::normal();
        let mut clock = 1_000_000_000u64;
        let mut now = || {
            clock += 10_000_000;
            clock
        };
        reap_with(std::slice::from_mut(&mut child), &mut now).unwrap();
        assert!(child.terminated);
        assert!(child.killed);
        assert!(child.exited);
        assert!(!other.terminated);
        assert!(!other.killed);
    }

    #[test]
    fn unreapable_child_does_not_skip_other_child_and_enforces_two_second_phases() {
        let mut stuck = FakeChild::normal();
        stuck.stuck_wait = true;
        let other = FakeChild::normal();
        let mut clock = 10_000_000_000u64;
        let mut calls = 0usize;
        let mut now = || {
            calls += 1;
            if calls == 3 {
                // First child took 1.5s in WaitTerminate.
                clock += 1_500_000_000;
            } else {
                clock += 1_000_000;
            }
            clock
        };
        let mut children = [stuck, other];
        let err = reap_with(&mut children, &mut now).unwrap_err();
        assert_eq!(err, ERR_UNREAPED_CHILD);
        assert!(children[0].killed);
        assert!(children[1].terminated);
        assert_eq!(children[1].wait_timeouts.len(), 2);
        // First wait had the full 2.0s budget; second child got the remaining shared budget (~0.5s).
        assert_eq!(children[0].wait_timeouts[0], Duration::from_secs(2));
        assert!(children[1].wait_timeouts[0] < Duration::from_secs(1));
        // Final wait phase starts a fresh 2.0s shared deadline.
        assert_eq!(children[0].wait_timeouts[1], Duration::from_secs(2));
    }

    #[test]
    fn reap_real_os_children_leaves_unowned_process_running() {
        #[cfg(windows)]
        let mut owned = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        #[cfg(not(windows))]
        let mut owned = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();

        #[cfg(windows)]
        let mut unowned = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        #[cfg(not(windows))]
        let mut unowned = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();

        let res = reap_std_children(std::slice::from_mut(&mut owned));
        assert!(res.is_ok(), "real child reap failed: {res:?}");
        assert!(matches!(owned.try_wait(), Ok(Some(_))));
        assert!(
            matches!(unowned.try_wait(), Ok(None)),
            "unowned process must remain untouched"
        );
        let _ = unowned.kill();
        let _ = unowned.wait();
    }

    #[test]
    fn cli_round_trip_duplicate_keys_and_malformed_state_refused() {
        let req = json!({
            "op": "private_config_retention",
            "launch_attempted": true,
            "app_state": "absent",
        });
        let mut out = Vec::new();
        assert_eq!(run_cli(req.to_string().as_bytes(), &mut out), 0);
        let reply: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["value"]["retain"], true);
        assert_eq!(reply["value"]["delete_dir"], false);
        assert_eq!(reply["value"]["signal_app"], false);

        for bad in [
            r#"{"op":"private_config_retention","launch_attempted":true,"launch_attempted":false,"app_state":"absent"}"#,
            r#"{"op":"private_config_retention","launch_attempted":true,"app_state":"unknown"}"#,
            r#"{"op":"private_config_retention","launch_attempted":true,"app_state":"absent","extra":1}"#,
            r#"{"op":"reap_owned","phase":"init","alive":[true],"now_ns":1,"extra":1}"#,
            r#"{"op":"reap_owned","phase":"step","state":{"phase":"wait_final","child_count":2,"alive":[5],"cursor":0,"deadline_ns":100,"awaiting_wait":true,"unreaped":false},"outcome":"exited","now_ns":50}"#,
            r#"{"op":"reap_owned","phase":"step","state":{"phase":"wait_terminate","child_count":2,"alive":[0,0],"cursor":0,"deadline_ns":100,"awaiting_wait":true,"unreaped":false},"outcome":"exited","now_ns":50}"#,
            r#"{"op":"reap_owned","phase":"step","state":{"phase":"wait_terminate","child_count":0,"alive":[],"cursor":0,"deadline_ns":100,"awaiting_wait":false,"unreaped":false},"now_ns":50}"#,
            r#"{"op":"reap_owned","phase":"step","state":{"phase":"wait_terminate","child_count":2,"alive":[],"cursor":0,"deadline_ns":100,"awaiting_wait":false,"unreaped":false},"now_ns":50}"#,
            r#"{"op":"reap_owned","phase":"step","state":{"phase":"after_terminate","child_count":1,"alive":[0],"cursor":0,"deadline_ns":0,"awaiting_wait":false,"unreaped":false},"outcome":"exited","now_ns":50}"#,
            r#"{"op":"reap_owned","phase":"step","state":{"phase":"wait_terminate","child_count":1,"alive":[0],"cursor":0,"deadline_ns":100,"awaiting_wait":true,"unreaped":false},"now_ns":50}"#,
            r#"{"op":"reap_owned","phase":"step","state":{"phase":"wait_terminate","child_count":1,"alive":[0],"cursor":0,"deadline_ns":100,"awaiting_wait":false,"unreaped":false},"outcome":"exited","now_ns":50}"#,
            r#"{"op":"reap_owned","phase":"step","state":{"phase":"wait_final","child_count":1,"alive":[0],"cursor":0,"deadline_ns":100,"awaiting_wait":false,"unreaped":false},"outcome":"exited","now_ns":50}"#,
            r#"{"op":"reap_owned","phase":"step","state":{"phase":"wait_final","child_count":1,"alive":[0],"cursor":0,"deadline_ns":100,"awaiting_wait":true,"unreaped":false},"now_ns":50}"#,
            r#"{"op":"nope"}"#,
        ] {
            let mut out = Vec::new();
            assert_eq!(run_cli(bad.as_bytes(), &mut out), 1, "{bad}");
            let reply: Value = serde_json::from_slice(&out).unwrap();
            assert_eq!(reply, json!({"ok": false, "error": ERR_INVALID_REQUEST}));
        }
    }

    #[test]
    fn reap_state_machine_handles_empty_already_exited_and_step_bound() {
        assert_eq!(reap_init(&[], 10).unwrap(), ReapStep::Done);

        // Already-exited children skip TerminateBatch and WaitTerminate, entering WaitFinal directly.
        let step = reap_init(&[false, false], 100).unwrap();
        let ReapStep::Wait {
            index,
            timeout,
            state,
        } = step
        else {
            panic!("expected WaitFinal wait step");
        };
        assert_eq!(index, 0);
        assert!((timeout - 2.0).abs() < 1e-9);
        assert_eq!(state.phase, ReapPhase::WaitFinal);

        let step = reap_step(state, Some(WaitOutcome::Exited), 150).unwrap();
        let ReapStep::Wait { index, state, .. } = step else {
            panic!("expected second child final wait");
        };
        assert_eq!(index, 1);
        assert_eq!(
            reap_step(state, Some(WaitOutcome::Exited), 200).unwrap(),
            ReapStep::Done
        );

        // Over-capacity child list is refused closed.
        let too_many = vec![true; MAX_CHILDREN + 1];
        assert_eq!(reap_init(&too_many, 0).unwrap_err(), ERR_INVALID_REQUEST);

        // Every retention decision preserves signal_app=false and retain == !delete_dir.
        for launch_attempted in [false, true] {
            for app_state in [
                AppLifecycleState::Absent,
                AppLifecycleState::Running,
                AppLifecycleState::Exited,
            ] {
                let plan = plan_private_config(launch_attempted, app_state);
                assert!(!plan.signal_app);
                assert_ne!(plan.retain, plan.delete_dir);
                assert!(!(plan.wait_app && plan.retain));
            }
        }
    }
}
