//! Bounded scalar-event scheduling. Host code pumps only from its owning thread.
//! No callback closures, host pointers, or second lifetime registry are stored here.
use super::*;

pub const TASK_LIMIT: usize = 64;
pub const QUEUED: u32 = 1;
pub const RUNNING: u32 = 2;
pub const COMPLETED: u32 = 3;
pub const CANCELLED: u32 = 4;
pub const CLOSED: i32 = 7;
handle!(TaskHandle);
result!(TaskResult, TaskHandle);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct TaskReceipt {
    pub status: i32,
    pub state: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PumpResult {
    pub status: i32,
    pub completed: u32,
}
pub(super) struct Task {
    event: Event,
    state: u32,
}
fn valid(event: Event) -> i32 {
    if event.version != VERSION {
        VERSION_MISMATCH
    } else if event.size != std::mem::size_of::<Event>() as u32
        || event.reserved != 0
        || event.kind == 0
    {
        MALFORMED
    } else {
        OK
    }
}
pub(super) fn invalidate(s: &mut Session, object: ObjectHandle) {
    for entry in s.tasks.iter_mut().flatten() {
        if entry.value.event.object == object && entry.value.state == QUEUED {
            entry.value.state = CANCELLED;
        }
    }
}

/// A task copies an event, not a callback. The session's registrations at execution
/// time receive it. Completion means callbacks returned, not that a model edit succeeded.
#[no_mangle]
pub extern "C" fn nh_task_submit(h: SessionHandle, event: Event) -> TaskResult {
    let mut handle = TaskHandle::default();
    let status = locked(|r| {
        let status = valid(event);
        if status != OK {
            return status;
        }
        // Producers may submit while a callback is running. No registration or
        // object lifetime is changed, and the pump's entry watermark bounds reentry.
        let Some(s) = r.session(h) else {
            return STALE;
        };
        if !s.accepting_tasks {
            return CLOSED;
        }
        if !matches!(
            get(&mut s.objects, event.object.slot, event.object.generation),
            Some(HostObject::Generic)
        ) {
            return STALE;
        }
        if s.tasks.len() == TASK_LIMIT && s.tasks.iter().all(Option::is_some) {
            return CAPACITY;
        }
        // Rejected producer traffic must not exhaust the process generation space.
        let Some(generation) = r.generation() else {
            return CAPACITY;
        };
        let Some(s) = r.session(h) else {
            return STALE;
        };
        let Some(slot) = insert(
            &mut s.tasks,
            TASK_LIMIT,
            generation,
            Task {
                event,
                state: QUEUED,
            },
        ) else {
            return CAPACITY;
        };
        handle = TaskHandle { slot, generation };
        OK
    });
    TaskResult { status, handle }
}
#[no_mangle]
pub extern "C" fn nh_task_poll(h: SessionHandle, task: TaskHandle) -> TaskReceipt {
    let mut state = 0;
    let status = locked(|r| {
        let Some(s) = r.session(h) else { return STALE };
        let Some(task) = get(&mut s.tasks, task.slot, task.generation) else {
            return STALE;
        };
        state = task.state;
        OK
    });
    TaskReceipt { status, state }
}
#[no_mangle]
pub extern "C" fn nh_task_cancel(h: SessionHandle, task: TaskHandle) -> i32 {
    locked(|r| {
        let Some(s) = r.session(h) else { return STALE };
        let Some(task) = get(&mut s.tasks, task.slot, task.generation) else {
            return STALE;
        };
        match task.state {
            QUEUED | CANCELLED => {
                task.state = CANCELLED;
                OK
            }
            RUNNING => BUSY,
            _ => CLOSED,
        }
    })
}
/// Receipts occupy capacity until explicitly released; no silent eviction.
#[no_mangle]
pub extern "C" fn nh_task_release(h: SessionHandle, task: TaskHandle) -> i32 {
    locked(|r| {
        let Some(s) = r.session(h) else { return STALE };
        let Some(value) = get(&mut s.tasks, task.slot, task.generation) else {
            return STALE;
        };
        if matches!(value.state, QUEUED | RUNNING) {
            return BUSY;
        }
        s.tasks[task.slot as usize - 1] = None;
        OK
    })
}
/// Successful close is a nonblocking drain fence. A running callback returns BUSY
/// without changing state. Stop producers before close/destroy; never spin in a callback.
#[no_mangle]
pub extern "C" fn nh_tasks_close(h: SessionHandle) -> i32 {
    locked(|r| {
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(e) => return e,
        };
        s.accepting_tasks = false;
        services::clear_redraws(s);
        for task in s.tasks.iter_mut().flatten() {
            if task.value.state == QUEUED {
                task.value.state = CANCELLED;
            }
        }
        OK
    })
}

/// Executes at most `budget` events already queued at entry, FIFO by submission.
/// Host owns main-thread enforcement. This bounds event count, not callback duration:
/// callbacks must cooperate and return promptly; there is no unsafe preemption.
#[no_mangle]
pub extern "C" fn nh_tasks_pump(h: SessionHandle, budget: u32) -> PumpResult {
    let mut completed = 0;
    if budget == 0 || budget as usize > TASK_LIMIT {
        return PumpResult {
            status: MALFORMED,
            completed,
        };
    }
    let mut watermark = 0;
    let status = locked(|r| {
        if let Err(e) = r.idle_session(h) {
            return e;
        }
        watermark = r.next.saturating_sub(1);
        OK
    });
    if status != OK {
        return PumpResult { status, completed };
    }
    for _ in 0..budget {
        let mut snapshot = [None; CALLBACKS];
        let mut picked = None;
        let status = locked(|r| {
            let s = match r.idle_session(h) {
                Ok(s) => s,
                Err(e) => return e,
            };
            let next = s
                .tasks
                .iter()
                .enumerate()
                .filter_map(|(i, e)| {
                    let e = e.as_ref()?;
                    (e.value.state == QUEUED && e.generation <= watermark)
                        .then_some((i, e.generation))
                })
                .min_by_key(|(_, generation)| *generation);
            let Some((slot, generation)) = next else {
                return OK;
            };
            let Some(task) = s
                .tasks
                .get_mut(slot)
                .and_then(Option::as_mut)
                .map(|e| &mut e.value)
            else {
                return FAILED;
            };
            task.state = RUNNING;
            picked = Some((slot, generation, task.event));
            for (dest, source) in snapshot.iter_mut().zip(&s.callbacks) {
                *dest = source.as_ref().map(|e| e.value);
            }
            s.in_flight = true;
            OK
        });
        if status != OK {
            return PumpResult { status, completed };
        }
        let Some((slot, generation, event)) = picked else {
            break;
        };
        for (callback, userdata) in snapshot.into_iter().flatten() {
            // Same fence as synchronous dispatch; no host call under the lock.
            unsafe { callback(userdata, event) };
        }
        let status = match REGISTRY.lock() {
            Ok(mut r) => match r.session(h) {
                Some(s) => {
                    // Running tasks cannot be released or invalidated while fenced.
                    s.in_flight = false;
                    match get(&mut s.tasks, slot as u32 + 1, generation) {
                        Some(task) => {
                            task.state = COMPLETED;
                            OK
                        }
                        None => FAILED,
                    }
                }
                None => STALE,
            },
            Err(_) => FAILED,
        };
        if status != OK {
            return PumpResult { status, completed };
        }
        completed += 1;
    }
    PumpResult {
        status: OK,
        completed,
    }
}
