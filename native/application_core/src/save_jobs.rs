//! Save/AutoSave scheduling and outcomes. Exact serialization/repair remains host/kernel work.
//! Each active job runs: enqueue -> `staged` -> `validated` -> (staged again, at most) ->
//! `finish`. `validated` decides what a finished worker means; the host applies it.
//! Shutdown uses the existing file-job wire vocabulary: wait (saves pending),
//! declined (approval needed), commit (saved/explicit discard), cancel (wait expired),
//! error (save failed). This keeps the ABI1 adapter unchanged.
//! An active save is never cancelled or replaced. Busy AutoSave declines; newest
//! queued user Save wins. A repair/retry retains the same active native job.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Create,
    Enqueue {
        queue: u64,
        autosave: bool,
    },
    Next {
        queue: u64,
    },
    /// The job's files are staged and its worker starts. `marks`: the history position the
    /// files hold; None (another document, or unreadable history) never certifies a save.
    Staged {
        queue: u64,
        job: u64,
        marks: Option<Marks>,
    },
    /// The worker ended. `same_document`: the staged document is still the open one.
    /// `current`: its history position now.
    Validated {
        queue: u64,
        job: u64,
        worker: Worker,
        same_document: bool,
        current: Option<Marks>,
    },
    Finish {
        queue: u64,
        job: u64,
        failed: bool,
    },
    /// Does the newest finished AutoSave hold exactly this state?
    Protected {
        queue: u64,
        current: Option<Marks>,
    },
    Info {
        queue: u64,
    },
    Intended {
        queue: u64,
    },
    Close {
        queue: u64,
    },
    BeginShutdown {
        queue: u64,
    },
    CancelShutdown {
        queue: u64,
    },
    ApproveShutdown {
        queue: u64,
        #[serde(default)]
        discard: bool,
    },
    ShutdownTick {
        queue: u64,
        modified: bool,
        protected: bool,
        #[serde(default)]
        wait_ms: u64,
    },
}
/// A position in one document's undo history, as the host read it.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marks {
    context: u64,
    serial: u64,
    state: u64,
    /// Set only while the history is uncertain.
    generation: Option<u64>,
}
/// How the background half of a save ended.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Worker {
    /// The file was validated, packed and is there.
    Written,
    /// The validator refused objects.
    Refused,
    /// It refused objects that were deleted after staging.
    RefusedDeleted,
    Error,
}
#[derive(Default, Serialize)]
struct Reply {
    action: &'static str,
    queue: u64,
    job: Option<u64>,
    replaced: Option<u64>,
}
/// OURS: a save re-staged because objects it refused were deleted meanwhile -- bounded.
const MAX_RESTAGES: u8 = 3;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The host stages (or repairs and stages again) on its main thread.
    Preparing,
    /// The worker validates and packs this staged state.
    Running(Option<Marks>),
    /// The file is written; the host applies the decision, then finishes.
    Written,
}
#[derive(Clone, Copy)]
struct Job {
    id: u64,
    autosave: bool,
    phase: Phase,
    restages: u8,
}
#[derive(Default)]
struct Queue {
    active: Option<Job>,
    pending: Option<Job>,
    closing: bool,
    approved: bool,
    discard: bool,
    /// Saves that failed in this session, and how many had when Exit was requested.
    failures: u64,
    failures_at_exit: u64,
    /// The state held by the newest finished AutoSave.
    recovery: Option<Marks>,
}
impl Queue {
    fn active(&mut self, job: u64) -> Result<&mut Job, &'static str> {
        self.active
            .as_mut()
            .filter(|active| active.id == job)
            .ok_or("invalid_save_completion")
    }
    fn end_shutdown(&mut self) {
        self.closing = false;
        self.approved = false;
        self.discard = false;
    }
    /// What the ended worker of the active job means.
    fn validated(
        &mut self,
        job: u64,
        worker: Worker,
        same_document: bool,
        current: Option<Marks>,
    ) -> Result<&'static str, &'static str> {
        let active = self.active(job)?;
        let Phase::Running(staged) = active.phase else {
            return Err("invalid_save_completion");
        };
        active.phase = Phase::Preparing;
        Ok(match worker {
            Worker::Error => "failed",
            // Only the open document can be repaired.
            Worker::Refused | Worker::RefusedDeleted if !same_document => "failed_closed",
            Worker::RefusedDeleted if active.restages < MAX_RESTAGES => {
                active.restages += 1;
                "restage"
            }
            Worker::Refused | Worker::RefusedDeleted => "repair",
            Worker::Written => {
                active.phase = Phase::Written;
                if active.autosave {
                    self.recovery = staged;
                    "autosaved"
                } else {
                    saved(staged, same_document, current)
                }
            }
        })
    }
}
/// What a written user save marks as saved: the STAGED state, never a later edit.
fn saved(staged: Option<Marks>, same_document: bool, current: Option<Marks>) -> &'static str {
    match (staged, current) {
        _ if !same_document => "saved_closed",
        (Some(staged), Some(current)) if staged == current => "saved",
        // Edited since: undoing back to the staged state reads unmodified again.
        (Some(staged), Some(current)) if staged.context == current.context => "saved_staged",
        // The staged position is unknown, or of another history: only the path is known.
        _ => "saved_path",
    }
}
#[derive(Default)]
struct Registry {
    queues: BTreeMap<u64, Queue>,
    next_queue: u64,
    next_job: u64,
}
impl Registry {
    fn execute(&mut self, request: Request) -> Result<Reply, &'static str> {
        if matches!(request, Request::Create) {
            if self.queues.len() >= 64 {
                return Err("save_queue_limit");
            }
            self.next_queue = self.next_queue.checked_add(1).ok_or("save_id_exhausted")?;
            self.queues.insert(self.next_queue, Queue::default());
            return Ok(Reply {
                queue: self.next_queue,
                action: "created",
                ..Reply::default()
            });
        }
        let id = match &request {
            Request::Create => unreachable!(),
            Request::Enqueue { queue, .. }
            | Request::Next { queue }
            | Request::Staged { queue, .. }
            | Request::Validated { queue, .. }
            | Request::Finish { queue, .. }
            | Request::Protected { queue, .. }
            | Request::Info { queue }
            | Request::Intended { queue }
            | Request::Close { queue }
            | Request::BeginShutdown { queue }
            | Request::CancelShutdown { queue }
            | Request::ApproveShutdown { queue, .. }
            | Request::ShutdownTick { queue, .. } => *queue,
        };
        let queue = self.queues.get_mut(&id).ok_or("invalid_save_queue")?;
        let mut reply = Reply {
            queue: id,
            ..Reply::default()
        };
        match request {
            Request::Create => unreachable!(),
            Request::Enqueue { autosave, .. } => {
                let busy = queue.active.is_some() || queue.pending.is_some();
                if autosave && busy {
                    reply.action = "declined";
                    return Ok(reply);
                }
                self.next_job = self.next_job.checked_add(1).ok_or("save_id_exhausted")?;
                let job = Job {
                    id: self.next_job,
                    autosave,
                    phase: Phase::Preparing,
                    restages: 0,
                };
                reply.job = Some(job.id);
                if busy {
                    reply.replaced = queue.pending.replace(job).map(|j| j.id);
                    reply.action = "queued";
                } else {
                    queue.active = Some(job);
                    reply.action = "start";
                }
            }
            Request::Next { .. } => {
                if queue.active.is_some() {
                    reply.action = "wait";
                } else if let Some(job) = queue.pending.take() {
                    reply.action = "start";
                    reply.job = Some(job.id);
                    queue.active = Some(job);
                } else {
                    reply.action = "idle";
                }
            }
            Request::Staged { job, marks, .. } => {
                let active = queue.active(job)?;
                if active.phase != Phase::Preparing {
                    return Err("invalid_save_stage");
                }
                active.phase = Phase::Running(marks);
                reply.action = "wait";
                reply.job = Some(job);
            }
            Request::Validated {
                job,
                worker,
                same_document,
                current,
                ..
            } => {
                reply.action = queue.validated(job, worker, same_document, current)?;
                reply.job = Some(job);
            }
            Request::Protected { current, .. } => {
                // A history belongs to one document, so its position names the document too.
                let held = current.is_some() && queue.recovery == current;
                reply.action = if held { "protected" } else { "idle" };
            }
            Request::Finish { job, failed, .. } => {
                // Nothing but a written file finishes as a success.
                if !failed && queue.active(job)?.phase != Phase::Written {
                    return Err("invalid_save_completion");
                }
                queue.active(job)?;
                queue.failures += u64::from(failed);
                queue.active = None;
                reply.action = "finished";
                reply.job = Some(job);
            }
            Request::Info { .. } => {
                reply.action = if queue.active.is_some() || queue.pending.is_some() {
                    "busy"
                } else {
                    "idle"
                };
                reply.job = queue.active.map(|j| j.id);
                reply.replaced = queue.pending.map(|j| j.id);
            }
            Request::Intended { .. } => {
                reply.action = "intended";
                reply.job = queue
                    .pending
                    .or(queue.active)
                    .filter(|j| !j.autosave)
                    .map(|j| j.id);
            }
            Request::BeginShutdown { .. } => {
                // The host coalesces an already-pending request. A new request
                // must never inherit an earlier completed No/Save approval.
                queue.end_shutdown();
                queue.closing = true;
                queue.failures_at_exit = queue.failures;
                reply.action = "wait";
            }
            Request::CancelShutdown { .. } => {
                queue.end_shutdown();
                reply.action = "cancelled";
            }
            Request::ApproveShutdown { discard, .. } => {
                if !queue.closing {
                    return Err("shutdown_not_requested");
                }
                queue.approved = true;
                queue.discard = discard;
                reply.action = "completed";
            }
            Request::ShutdownTick {
                modified,
                protected,
                wait_ms,
                ..
            } => {
                reply.action = if !queue.closing {
                    "idle"
                } else if queue.failures != queue.failures_at_exit {
                    // A save failed since Exit was requested.
                    queue.end_shutdown();
                    "error"
                } else if queue.active.is_some() || queue.pending.is_some() {
                    if wait_ms >= 30_000 {
                        // OURS: bound Exit's wait, never cancel the user's Save.
                        queue.end_shutdown();
                        "cancel"
                    } else {
                        "wait"
                    }
                } else if modified && !queue.approved {
                    "declined"
                } else if protected || queue.discard {
                    "commit"
                } else {
                    // A requested Save did not make this state clean. Never
                    // substitute an unsolicited recovery write for Yes or No.
                    queue.end_shutdown();
                    "error"
                };
            }
            Request::Close { .. } => {
                if queue.active.is_some() || queue.pending.is_some() {
                    return Err("save_queue_busy");
                }
                self.queues.remove(&id);
                reply.action = "closed";
            }
        }
        Ok(reply)
    }
}
static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_save_jobs_abi() -> u32 {
    2
}
fn dispatch(input: &[u8], registry: &Mutex<Registry>) -> Vec<u8> {
    let text = match std::str::from_utf8(input) {
        Ok(t) => t,
        Err(_) => return super::error("invalid_utf8"),
    };
    if let Err(code) = crate::wire::preflight(text) {
        return super::error(code);
    }
    let request = match serde_json::from_str::<Request>(text) {
        Ok(r) => r,
        Err(_) => return super::error("invalid_save_request"),
    };
    let mut output = Vec::with_capacity(4096);
    let reply = match registry.lock() {
        Ok(mut r) => r.execute(request),
        Err(_) => return super::error("registry_poisoned"),
    };
    match reply {
        Ok(reply) => {
            #[derive(Serialize)]
            struct Success {
                status: &'static str,
                #[serde(flatten)]
                reply: Reply,
            }
            serde_json::to_writer(
                &mut output,
                &Success {
                    status: "ok",
                    reply,
                },
            )
            .expect("fixed save reply serializes");
            output
        }
        Err(code) => super::error(code),
    }
}
/// Same bounded descriptors/no-mutation-retry contract as load jobs.
/// # Safety
/// Input/output must be readable/writable for their declared lengths. No pointers retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_save_jobs_json(
    input: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> isize {
    if output.is_null() || capacity > 65536 {
        return -1;
    }
    let bytes = super::contain(|| {
        if capacity < 4096 {
            return super::error("output_too_small");
        }
        if input.is_null() || length > 65536 {
            return super::error("invalid_save_input");
        }
        // SAFETY: caller owns bounded buffers for this call.
        dispatch(
            unsafe { std::slice::from_raw_parts(input, length) },
            REGISTRY.get_or_init(|| Mutex::new(Registry::default())),
        )
    });
    if bytes.len() <= capacity {
        // SAFETY: output capacity checked, owned source bytes do not overlap retained data.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
        }
    }
    bytes.len() as isize
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shutdown_waits_for_user_save_and_pending_before_ready() {
        let mut r = Registry::default();
        let q = create(&mut r);
        let first = enqueue(&mut r, q, false).job.unwrap();
        let second = enqueue(&mut r, q, false).job.unwrap();
        r.execute(Request::BeginShutdown { queue: q }).unwrap();
        let tick = |r: &mut Registry| {
            r.execute(Request::ShutdownTick {
                queue: q,
                modified: false,
                protected: true,
                wait_ms: 0,
            })
            .unwrap()
            .action
        };
        assert_eq!(tick(&mut r), "wait");
        complete(&mut r, q, first).unwrap();
        assert_eq!(tick(&mut r), "wait");
        r.execute(Request::Next { queue: q }).unwrap();
        complete(&mut r, q, second).unwrap();
        assert_eq!(tick(&mut r), "commit");
    }
    #[test]
    fn shutdown_requires_save_or_explicit_discard_and_cancel_never_cancels_save() {
        let mut r = Registry::default();
        let q = create(&mut r);
        r.execute(Request::BeginShutdown { queue: q }).unwrap();
        let tick = |r: &mut Registry, protected| {
            r.execute(Request::ShutdownTick {
                queue: q,
                modified: true,
                protected,
                wait_ms: 0,
            })
            .unwrap()
            .action
        };
        assert_eq!(tick(&mut r, false), "declined");
        // An autosave is protection, not the caller's approval to exit.
        assert_eq!(tick(&mut r, true), "declined");
        r.execute(Request::ApproveShutdown {
            queue: q,
            discard: false,
        })
        .unwrap();
        assert_eq!(tick(&mut r, false), "error");
        r.execute(Request::BeginShutdown { queue: q }).unwrap();
        r.execute(Request::ApproveShutdown {
            queue: q,
            discard: false,
        })
        .unwrap();
        assert_eq!(tick(&mut r, true), "commit");
        let job = enqueue(&mut r, q, false).job.unwrap();
        r.execute(Request::CancelShutdown { queue: q }).unwrap();
        assert_eq!(tick(&mut r, true), "idle");
        assert_eq!(
            r.execute(Request::Info { queue: q }).unwrap().job,
            Some(job)
        );
        r.execute(Request::BeginShutdown { queue: q }).unwrap();
        finish(&mut r, q, job, true).unwrap();
        assert_eq!(tick(&mut r, true), "error");
        assert_eq!(tick(&mut r, true), "idle");
    }
    #[test]
    fn explicit_discard_commits_without_recovery_but_not_over_a_user_save() {
        let mut r = Registry::default();
        let q = create(&mut r);
        r.execute(Request::BeginShutdown { queue: q }).unwrap();
        r.execute(Request::ApproveShutdown {
            queue: q,
            discard: true,
        })
        .unwrap();
        let job = enqueue(&mut r, q, false).job.unwrap();
        let tick = |r: &mut Registry| {
            r.execute(Request::ShutdownTick {
                queue: q,
                modified: true,
                protected: false,
                wait_ms: 0,
            })
            .unwrap()
            .action
        };
        assert_eq!(tick(&mut r), "wait");
        complete(&mut r, q, job).unwrap();
        assert_eq!(tick(&mut r), "commit");
        // A fresh request must reset approval even after a completed request,
        // without relying on an intervening Cancel.
        r.execute(Request::BeginShutdown { queue: q }).unwrap();
        assert_eq!(
            tick(&mut r),
            "declined",
            "old No must not authorize another Exit"
        );
    }
    #[test]
    fn exit_wait_is_bounded_without_cancelling_active_or_queued_saves() {
        let mut r = Registry::default();
        let q = create(&mut r);
        let first = enqueue(&mut r, q, false).job.unwrap();
        let second = enqueue(&mut r, q, false).job.unwrap();
        r.execute(Request::BeginShutdown { queue: q }).unwrap();
        let tick = |r: &mut Registry, wait_ms| {
            r.execute(Request::ShutdownTick {
                queue: q,
                modified: false,
                protected: true,
                wait_ms,
            })
            .unwrap()
            .action
        };
        assert_eq!(tick(&mut r, 29_999), "wait");
        assert_eq!(tick(&mut r, 30_000), "cancel");
        let info = r.execute(Request::Info { queue: q }).unwrap();
        assert_eq!(info.job, Some(first));
        assert_eq!(info.replaced, Some(second));
        assert_eq!(tick(&mut r, 30_001), "idle");
    }
    fn finish(r: &mut Registry, q: u64, job: u64, failed: bool) -> Result<Reply, &'static str> {
        r.execute(Request::Finish {
            queue: q,
            job,
            failed,
        })
    }
    fn create(r: &mut Registry) -> u64 {
        r.execute(Request::Create).unwrap().queue
    }
    fn enqueue(r: &mut Registry, q: u64, auto: bool) -> Reply {
        r.execute(Request::Enqueue {
            queue: q,
            autosave: auto,
        })
        .unwrap()
    }
    #[test]
    fn user_save_never_replaces_active_and_latest_pending_wins() {
        let mut r = Registry::default();
        let q = create(&mut r);
        let a = enqueue(&mut r, q, false);
        assert_eq!(a.action, "start");
        let b = enqueue(&mut r, q, false);
        assert_eq!(b.action, "queued");
        let c = enqueue(&mut r, q, false);
        assert_eq!(c.replaced, b.job);
        assert_eq!(r.queues[&q].active.map(|j| j.id), a.job);
        complete(&mut r, q, a.job.unwrap()).unwrap();
        assert_eq!(r.execute(Request::Next { queue: q }).unwrap().job, c.job);
    }
    #[test]
    fn autosave_never_queues_or_displaces_user_work() {
        let mut r = Registry::default();
        let q = create(&mut r);
        let a = enqueue(&mut r, q, true);
        assert_eq!(a.action, "start");
        let b = enqueue(&mut r, q, false);
        assert_eq!(b.action, "queued");
        assert_eq!(enqueue(&mut r, q, true).action, "declined");
        assert_eq!(r.queues[&q].pending.map(|j| j.id), b.job);
        assert_eq!(
            r.execute(Request::Intended { queue: q }).unwrap().job,
            b.job
        );
    }
    #[test]
    fn close_and_completion_cannot_discard_an_active_save() {
        let mut r = Registry::default();
        let q = create(&mut r);
        let a = enqueue(&mut r, q, false).job.unwrap();
        assert!(r.execute(Request::Close { queue: q }).is_err());
        assert!(finish(&mut r, q, a + 1, true).is_err());
        assert_eq!(
            r.execute(Request::Next { queue: q }).unwrap().action,
            "wait"
        );
        complete(&mut r, q, a).unwrap();
        assert!(finish(&mut r, q, a, true).is_err());
        r.execute(Request::Close { queue: q }).unwrap();
        assert!(!r.queues.contains_key(&q));
    }
    #[test]
    fn autosave_has_no_user_target_and_read_queries_are_pure() {
        let mut r = Registry::default();
        let q = create(&mut r);
        enqueue(&mut r, q, true);
        for _ in 0..3 {
            assert!(
                r.execute(Request::Intended { queue: q })
                    .unwrap()
                    .job
                    .is_none()
            );
            assert_eq!(
                r.execute(Request::Info { queue: q }).unwrap().action,
                "busy"
            );
        }
        assert!(r.queues[&q].active.is_some());
        assert!(r.queues[&q].pending.is_none());
    }

    // History positions of one document (context 7), and of another one (context 8).
    const STAGED: Marks = Marks {
        context: 7,
        serial: 3,
        state: 10,
        generation: None,
    };
    const EDITED: Marks = Marks {
        serial: 4,
        state: 11,
        ..STAGED
    };
    const OTHER: Marks = Marks {
        context: 8,
        ..STAGED
    };
    fn staged(r: &mut Registry, q: u64, job: u64, marks: Option<Marks>) {
        let reply = r.execute(Request::Staged {
            queue: q,
            job,
            marks,
        });
        assert_eq!(reply.unwrap().action, "wait");
    }
    fn validated(
        r: &mut Registry,
        q: u64,
        job: u64,
        worker: Worker,
        same_document: bool,
        current: Option<Marks>,
    ) -> Result<&'static str, &'static str> {
        r.execute(Request::Validated {
            queue: q,
            job,
            worker,
            same_document,
            current,
        })
        .map(|reply| reply.action)
    }
    fn complete(r: &mut Registry, q: u64, job: u64) -> Result<Reply, &'static str> {
        staged(r, q, job, Some(STAGED));
        validated(r, q, job, Worker::Written, true, Some(STAGED))?;
        finish(r, q, job, false)
    }
    fn protected(r: &mut Registry, q: u64, current: Option<Marks>) -> bool {
        let action = r
            .execute(Request::Protected { queue: q, current })
            .unwrap()
            .action;
        assert!(matches!(action, "protected" | "idle"));
        action == "protected"
    }
    fn exit_tick(r: &mut Registry, q: u64) -> &'static str {
        r.execute(Request::ShutdownTick {
            queue: q,
            modified: false,
            protected: true,
            wait_ms: 0,
        })
        .unwrap()
        .action
    }

    #[test]
    fn a_written_save_marks_the_staged_state_and_never_a_later_edit() {
        let uncertain = |generation| Marks {
            generation: Some(generation),
            ..STAGED
        };
        for (marks, same_document, current, expected) in [
            (Some(STAGED), true, Some(STAGED), "saved"),
            (Some(STAGED), true, Some(EDITED), "saved_staged"),
            // Same undo record, other state (an edit undone and redone differently).
            (
                Some(STAGED),
                true,
                Some(Marks {
                    state: 11,
                    ..STAGED
                }),
                "saved_staged",
            ),
            (
                Some(STAGED),
                true,
                Some(Marks {
                    serial: 4,
                    ..STAGED
                }),
                "saved_staged",
            ),
            // The history became uncertain, or changed while uncertain.
            (Some(STAGED), true, Some(uncertain(1)), "saved_staged"),
            (Some(uncertain(1)), true, Some(uncertain(1)), "saved"),
            (Some(uncertain(1)), true, Some(uncertain(2)), "saved_staged"),
            // Unreadable at staging, unreadable now, or a new history: only the path.
            (None, true, Some(STAGED), "saved_path"),
            (Some(STAGED), true, None, "saved_path"),
            (None, true, None, "saved_path"),
            (Some(STAGED), true, Some(OTHER), "saved_path"),
            // Closed meanwhile: the document now open is not marked at all, even
            // when its history position looks the same.
            (Some(STAGED), false, Some(STAGED), "saved_closed"),
            (Some(STAGED), false, Some(OTHER), "saved_closed"),
            (None, false, None, "saved_closed"),
        ] {
            let mut r = Registry::default();
            let q = create(&mut r);
            let job = enqueue(&mut r, q, false).job.unwrap();
            staged(&mut r, q, job, marks);
            let action = validated(&mut r, q, job, Worker::Written, same_document, current);
            assert_eq!(action, Ok(expected));
            finish(&mut r, q, job, false).unwrap();
        }
    }
    #[test]
    fn a_failed_save_never_reads_as_saved_and_only_a_written_one_finishes_well() {
        for autosave in [false, true] {
            for (worker, same_document, expected) in [
                (Worker::Error, true, "failed"),
                (Worker::Error, false, "failed"),
                (Worker::Refused, true, "repair"),
                (Worker::RefusedDeleted, true, "restage"),
                // Closed meanwhile: there is no open document to repair.
                (Worker::Refused, false, "failed_closed"),
                (Worker::RefusedDeleted, false, "failed_closed"),
            ] {
                let mut r = Registry::default();
                let q = create(&mut r);
                let job = enqueue(&mut r, q, autosave).job.unwrap();
                assert!(finish(&mut r, q, job, false).is_err(), "never staged");
                staged(&mut r, q, job, Some(STAGED));
                assert!(finish(&mut r, q, job, false).is_err(), "still running");
                let action = validated(&mut r, q, job, worker, same_document, Some(STAGED));
                assert_eq!(action, Ok(expected));
                assert!(finish(&mut r, q, job, false).is_err(), "{expected}");
                assert!(!protected(&mut r, q, Some(STAGED)));
                assert_eq!(
                    r.execute(Request::Info { queue: q }).unwrap().action,
                    "busy"
                );
                finish(&mut r, q, job, true).unwrap();
                assert_eq!(
                    r.execute(Request::Info { queue: q }).unwrap().action,
                    "idle"
                );
            }
        }
    }
    #[test]
    fn a_worker_result_counts_once_and_only_for_the_running_job() {
        let mut r = Registry::default();
        let q = create(&mut r);
        let job = enqueue(&mut r, q, false).job.unwrap();
        let queued = enqueue(&mut r, q, false).job.unwrap();
        let written =
            |r: &mut Registry, job| validated(r, q, job, Worker::Written, true, Some(STAGED));
        assert!(written(&mut r, job).is_err(), "not staged yet");
        staged(&mut r, q, job, Some(STAGED));
        let again = Request::Staged {
            queue: q,
            job,
            marks: Some(EDITED),
        };
        assert!(
            r.execute(again).is_err(),
            "the running files' state is fixed"
        );
        assert!(
            written(&mut r, queued).is_err(),
            "the queued save has not run"
        );
        assert_eq!(written(&mut r, job), Ok("saved"));
        assert!(written(&mut r, job).is_err(), "already decided");
        finish(&mut r, q, job, false).unwrap();
        assert_eq!(
            r.execute(Request::Next { queue: q }).unwrap().job,
            Some(queued)
        );
        assert!(written(&mut r, queued).is_err(), "started, not staged");
    }
    #[test]
    fn deleted_refusals_restage_three_times_then_are_repaired_on_the_newest_state() {
        let mut r = Registry::default();
        let q = create(&mut r);
        let job = enqueue(&mut r, q, false).job.unwrap();
        let mut round = |worker, marks, current| {
            staged(&mut r, q, job, Some(marks));
            validated(&mut r, q, job, worker, true, Some(current)).unwrap()
        };
        assert_eq!(round(Worker::RefusedDeleted, STAGED, EDITED), "restage");
        assert_eq!(round(Worker::RefusedDeleted, EDITED, EDITED), "restage");
        // A repair in between neither uses up nor resets the count.
        assert_eq!(round(Worker::Refused, EDITED, EDITED), "repair");
        assert_eq!(round(Worker::RefusedDeleted, EDITED, EDITED), "restage");
        assert_eq!(round(Worker::RefusedDeleted, EDITED, EDITED), "repair");
        assert_eq!(round(Worker::Refused, EDITED, EDITED), "repair");
        // The files now hold the edited state, so the first staging no longer counts.
        assert_eq!(round(Worker::Written, EDITED, EDITED), "saved");
        finish(&mut r, q, job, false).unwrap();
        // The next save counts from zero.
        let next = enqueue(&mut r, q, false).job.unwrap();
        staged(&mut r, q, next, Some(EDITED));
        let action = validated(&mut r, q, next, Worker::RefusedDeleted, true, Some(EDITED));
        assert_eq!(action, Ok("restage"));
    }
    #[test]
    fn autosave_protects_exactly_its_staged_state_and_marks_nothing_saved() {
        let mut r = Registry::default();
        let q = create(&mut r);
        assert!(!protected(&mut r, q, Some(STAGED)), "no autosave yet");
        assert!(!protected(&mut r, q, None));
        let autosave = |r: &mut Registry, marks| {
            let job = enqueue(r, q, true).job.unwrap();
            staged(r, q, job, marks);
            // Edited while it ran: still only a recovery copy of the staged state.
            let action = validated(r, q, job, Worker::Written, true, Some(EDITED));
            assert_eq!(action, Ok("autosaved"));
            finish(r, q, job, false).unwrap();
        };
        autosave(&mut r, Some(STAGED));
        assert!(protected(&mut r, q, Some(STAGED)));
        assert!(
            !protected(&mut r, q, Some(EDITED)),
            "newer work is not in it"
        );
        assert!(!protected(&mut r, q, Some(OTHER)));
        // A failed AutoSave keeps the older copy; a newer one replaces it.
        let job = enqueue(&mut r, q, true).job.unwrap();
        staged(&mut r, q, job, Some(EDITED));
        validated(&mut r, q, job, Worker::Error, true, Some(EDITED)).unwrap();
        finish(&mut r, q, job, true).unwrap();
        assert!(protected(&mut r, q, Some(STAGED)));
        assert!(!protected(&mut r, q, Some(EDITED)));
        autosave(&mut r, Some(EDITED));
        assert!(protected(&mut r, q, Some(EDITED)));
        assert!(!protected(&mut r, q, Some(STAGED)));
        // One of an unreadable state protects nothing.
        autosave(&mut r, None);
        assert!(!protected(&mut r, q, None));
        assert!(!protected(&mut r, q, Some(EDITED)));
    }
    #[test]
    fn exit_stops_for_a_save_that_fails_after_it_was_requested() {
        let mut r = Registry::default();
        let q = create(&mut r);
        // A failure from before Exit does not block it.
        let old = enqueue(&mut r, q, false).job.unwrap();
        finish(&mut r, q, old, true).unwrap();
        r.execute(Request::BeginShutdown { queue: q }).unwrap();
        assert_eq!(exit_tick(&mut r, q), "commit");
        // One that ends well while Exit waits does not either; one that fails does.
        for (failed, expected) in [(false, "commit"), (true, "error")] {
            let job = enqueue(&mut r, q, false).job.unwrap();
            r.execute(Request::BeginShutdown { queue: q }).unwrap();
            assert_eq!(exit_tick(&mut r, q), "wait");
            if failed {
                finish(&mut r, q, job, true).unwrap();
            } else {
                complete(&mut r, q, job).unwrap();
            }
            assert_eq!(exit_tick(&mut r, q), expected);
        }
        assert_eq!(exit_tick(&mut r, q), "idle", "that Exit is over");
        // Asking again starts from the failures so far.
        r.execute(Request::BeginShutdown { queue: q }).unwrap();
        assert_eq!(exit_tick(&mut r, q), "commit");
        // A failure blocks Exit even while a queued save is still waiting.
        let first = enqueue(&mut r, q, false).job.unwrap();
        enqueue(&mut r, q, false);
        r.execute(Request::BeginShutdown { queue: q }).unwrap();
        finish(&mut r, q, first, true).unwrap();
        assert_eq!(exit_tick(&mut r, q), "error");
    }
}
