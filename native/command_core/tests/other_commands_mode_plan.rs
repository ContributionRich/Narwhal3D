//! `nc_mode_plan`: the activated HideSwap/LockSwap (#729) and ShowSelected/
//! UnlockSelected (#730) decisions, through the C record the host calls.
use narwhal_command_core::other_commands::mode_plan::*;
use narwhal_command_core::{ABI_VERSION, CAPACITY, MALFORMED, OK};

const N: u8 = MODE_NORMAL;
const H: u8 = MODE_HIDDEN;
const L: u8 = MODE_LOCKED;
const IDEF: u8 = 3; // rhino3dm ObjectMode.InstanceDefinitionObject

#[derive(Debug, PartialEq)]
struct Out {
    status: i32,
    outcome: u32,
    changed: u32,
    modes: Vec<u8>,
    message: String,
}

fn call(operation: u32, phase: u32, modes: &[u8], targets: &[u32], capacity: usize) -> Out {
    let mut new_modes = vec![0xEEu8; modes.len()];
    let mut message = vec![0u8; capacity];
    let mut r = ModePlanRequest {
        version: ABI_VERSION,
        size: std::mem::size_of::<ModePlanRequest>() as u32,
        operation,
        phase,
        modes: modes.as_ptr(),
        count: modes.len(),
        targets: targets.as_ptr(),
        target_count: targets.len(),
        new_modes: new_modes.as_mut_ptr(),
        outcome: 99,
        changed: 99,
        message: message.as_mut_ptr(),
        message_capacity: capacity,
        message_len: 0,
    };
    let status = unsafe { nc_mode_plan(&mut r) };
    let len = r.message_len.min(capacity);
    Out {
        status,
        outcome: r.outcome,
        changed: r.changed,
        modes: new_modes,
        message: String::from_utf8(message[..len].to_vec()).unwrap(),
    }
}

fn plan(operation: u32, phase: u32, modes: &[u8], targets: &[u32]) -> Out {
    call(operation, phase, modes, targets, 256)
}

#[test]
fn hide_swap_swaps_both_directions_and_leaves_locked_alone() {
    // A, A2 visible; B hidden; C locked; D an instance-definition row.
    let out = plan(
        MODE_PLAN_HIDE_SWAP,
        MODE_PLAN_BEGIN,
        &[N, N, H, L, IDEF],
        &[],
    );
    assert_eq!(out.status, OK);
    assert_eq!(out.outcome, MODE_PLAN_READY);
    assert_eq!(out.modes, vec![H, H, N, L, IDEF]);
    assert_eq!(out.changed, 3);
    assert_eq!(out.message, "Hid 2 objects, showed 1 object.");
}

#[test]
fn lock_swap_swaps_both_directions_and_leaves_hidden_alone() {
    let out = plan(MODE_PLAN_LOCK_SWAP, MODE_PLAN_BEGIN, &[N, N, L, H], &[]);
    assert_eq!((out.status, out.outcome), (OK, MODE_PLAN_READY));
    assert_eq!(out.modes, vec![L, L, N, H]);
    assert_eq!(out.message, "Locked 2 objects, unlocked 1 object.");
}

#[test]
fn swap_is_an_involution() {
    let start = [N, H, L, N, H, H, L];
    for op in [MODE_PLAN_HIDE_SWAP, MODE_PLAN_LOCK_SWAP] {
        let once = plan(op, MODE_PLAN_BEGIN, &start, &[]);
        let twice = plan(op, MODE_PLAN_BEGIN, &once.modes, &[]);
        assert_eq!(twice.modes, start.to_vec(), "op {op}");
    }
}

#[test]
fn swap_with_nothing_eligible_is_a_reported_no_change() {
    for (op, doc, text) in [
        (
            MODE_PLAN_HIDE_SWAP,
            vec![],
            "No visible or hidden objects to swap.",
        ),
        (
            MODE_PLAN_HIDE_SWAP,
            vec![L, IDEF],
            "No visible or hidden objects to swap.",
        ),
        (
            MODE_PLAN_LOCK_SWAP,
            vec![],
            "No unlocked or locked objects to swap.",
        ),
        (
            MODE_PLAN_LOCK_SWAP,
            vec![H],
            "No unlocked or locked objects to swap.",
        ),
    ] {
        let out = plan(op, MODE_PLAN_BEGIN, &doc, &[]);
        assert_eq!(
            (out.status, out.outcome, out.changed),
            (OK, MODE_PLAN_NO_CHANGE, 0)
        );
        assert_eq!(out.message, text);
        assert!(
            out.modes.iter().all(|&m| m == 0xEE),
            "no row written on no-change"
        );
    }
}

#[test]
fn swap_single_direction_counts() {
    let out = plan(MODE_PLAN_HIDE_SWAP, MODE_PLAN_BEGIN, &[N], &[]);
    assert_eq!(
        (out.modes.clone(), out.message.as_str()),
        (vec![H], "Hid 1 object, showed 0 objects.")
    );
    let out = plan(MODE_PLAN_LOCK_SWAP, MODE_PLAN_BEGIN, &[L], &[]);
    assert_eq!(
        (out.modes.clone(), out.message.as_str()),
        (vec![N], "Locked 0 objects, unlocked 1 object.")
    );
}

#[test]
fn swaps_take_no_targets_and_no_confirm_phase() {
    assert_eq!(
        plan(MODE_PLAN_HIDE_SWAP, MODE_PLAN_BEGIN, &[N], &[0]).status,
        MALFORMED
    );
    assert_eq!(
        plan(MODE_PLAN_LOCK_SWAP, MODE_PLAN_CONFIRM, &[N], &[]).status,
        MALFORMED
    );
}

#[test]
fn show_selected_with_nothing_hidden_says_so_without_prompting() {
    let out = plan(MODE_PLAN_SHOW_SELECTED, MODE_PLAN_BEGIN, &[N, L], &[0]);
    assert_eq!((out.status, out.outcome), (OK, MODE_PLAN_NO_CHANGE));
    assert_eq!(out.message, "No objects are hidden.");
}

#[test]
fn unlock_selected_with_nothing_locked_still_prompts() {
    // The reference wording for UnlockSelected with nothing locked was not measured.
    let out = plan(MODE_PLAN_UNLOCK_SELECTED, MODE_PLAN_BEGIN, &[N], &[]);
    assert_eq!(
        (out.status, out.outcome, out.message.as_str()),
        (OK, MODE_PLAN_PROMPT, "")
    );
}

#[test]
fn a_preselection_in_the_state_runs_at_once_only_on_that_object() {
    // A, B hidden; only A is selected.
    let out = plan(MODE_PLAN_SHOW_SELECTED, MODE_PLAN_BEGIN, &[H, H], &[0]);
    assert_eq!(
        (out.status, out.outcome, out.changed),
        (OK, MODE_PLAN_READY, 1)
    );
    assert_eq!(out.modes, vec![N, H]);
    assert_eq!(out.message, "Showed 1 object");
    let out = plan(
        MODE_PLAN_UNLOCK_SELECTED,
        MODE_PLAN_BEGIN,
        &[L, L, L],
        &[2, 0],
    );
    assert_eq!(out.modes, vec![N, L, N]);
    assert_eq!(out.message, "Unlocked 2 objects");
}

#[test]
fn a_normal_selection_does_not_answer_the_prompt() {
    // A visible + selected, B hidden: the command prompts.
    let out = plan(MODE_PLAN_SHOW_SELECTED, MODE_PLAN_BEGIN, &[N, H], &[0]);
    assert_eq!((out.status, out.outcome), (OK, MODE_PLAN_PROMPT));
    let out = plan(MODE_PLAN_UNLOCK_SELECTED, MODE_PLAN_BEGIN, &[N, L], &[0]);
    assert_eq!((out.status, out.outcome), (OK, MODE_PLAN_PROMPT));
}

#[test]
fn confirm_with_none_in_state_ends_silently() {
    for op in [MODE_PLAN_SHOW_SELECTED, MODE_PLAN_UNLOCK_SELECTED] {
        let doc = [N, if op == MODE_PLAN_SHOW_SELECTED { H } else { L }];
        for targets in [&[][..], &[0][..]] {
            let out = plan(op, MODE_PLAN_CONFIRM, &doc, targets);
            assert_eq!(
                (out.status, out.outcome, out.changed),
                (OK, MODE_PLAN_NO_CHANGE, 0)
            );
            assert_eq!(out.message, "", "silent");
        }
    }
}

#[test]
fn confirm_releases_only_the_named_objects_in_state() {
    // A visible, B hidden, C locked, D hidden: the prompt picked A, B and C.
    let out = plan(
        MODE_PLAN_SHOW_SELECTED,
        MODE_PLAN_CONFIRM,
        &[N, H, L, H],
        &[0, 1, 2, 1],
    );
    assert_eq!(
        (out.status, out.outcome, out.changed),
        (OK, MODE_PLAN_READY, 1)
    );
    assert_eq!(out.modes, vec![N, N, L, H]);
    assert_eq!(out.message, "Showed 1 object");
    let out = plan(
        MODE_PLAN_UNLOCK_SELECTED,
        MODE_PLAN_CONFIRM,
        &[N, H, L, L],
        &[3, 2],
    );
    assert_eq!(out.modes, vec![N, H, N, N]);
    assert_eq!(out.message, "Unlocked 2 objects");
}

#[test]
fn rows_sharing_a_name_are_decided_from_their_own_mode() {
    // Two rows the host mapped from one name: one hidden, one locked.
    let out = plan(MODE_PLAN_SHOW_SELECTED, MODE_PLAN_CONFIRM, &[H, L], &[0, 1]);
    assert_eq!(out.modes, vec![N, L]);
}

#[test]
fn malformed_records_are_refused_without_writing() {
    assert_eq!(
        plan(MODE_PLAN_SHOW_SELECTED, MODE_PLAN_CONFIRM, &[H], &[1]).status,
        MALFORMED
    );
    assert_eq!(plan(9, MODE_PLAN_BEGIN, &[H], &[]).status, MALFORMED);
    assert_eq!(
        plan(MODE_PLAN_SHOW_SELECTED, 7, &[H], &[]).status,
        MALFORMED
    );
    assert_eq!(unsafe { nc_mode_plan(std::ptr::null_mut()) }, MALFORMED);
    let modes = [N];
    let mut r = ModePlanRequest {
        version: ABI_VERSION,
        size: 3,
        operation: MODE_PLAN_HIDE_SWAP,
        phase: 0,
        modes: modes.as_ptr(),
        count: 1,
        targets: std::ptr::null(),
        target_count: 0,
        new_modes: std::ptr::null_mut(),
        outcome: 0,
        changed: 0,
        message: std::ptr::null_mut(),
        message_capacity: 0,
        message_len: 0,
    };
    assert_eq!(unsafe { nc_mode_plan(&mut r) }, MALFORMED);
}

#[test]
fn a_short_message_buffer_reports_capacity_then_succeeds() {
    let short = call(MODE_PLAN_HIDE_SWAP, MODE_PLAN_BEGIN, &[N, H], &[], 29);
    assert_eq!(short.status, CAPACITY);
    assert_eq!(short.modes, vec![0xEE, 0xEE], "nothing written on CAPACITY");
    let full = call(MODE_PLAN_HIDE_SWAP, MODE_PLAN_BEGIN, &[N, H], &[], 30);
    assert_eq!(full.status, OK);
    assert_eq!(full.message, "Hid 1 object, showed 1 object.");
}
