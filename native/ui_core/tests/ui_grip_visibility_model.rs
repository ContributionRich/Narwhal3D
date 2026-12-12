//! Independent literal controls and C ABI boundary tests for
//! `ui_grip_visibility_model` (#825).
//!
//! GPL-3.0-or-later.

use narwhal_ui_core::ui_grip_visibility_model::{
    narwhal_ui_grip_visibility_abi, narwhal_ui_grip_visibility_create,
    narwhal_ui_grip_visibility_destroy, narwhal_ui_grip_visibility_update, GripKey,
    GripVisibilityState, MarkerClass, NarwhalGripVisibilityReply, NarwhalGripVisibilityRequest,
    NarwhalPointRowInput, PointRowInput, UiError, FLAG_HAS_PANE, FLAG_HAS_PRINT_PANE,
    FLAG_SEED_PREV_SELECTION, ROW_KIND_CONTROL_POINT, ROW_KIND_DOCUMENT_POINT, STATUS_ERR_ARG,
    STATUS_ERR_SHORT, STATUS_ERR_STALE, STATUS_OK,
};
use std::collections::BTreeMap;
use std::ptr;

const ID_A: u64 = 101;
const ID_B: u64 = 202;
const ID_C: u64 = 303;
const PANE_P: u64 = 10;
const PANE_Q: u64 = 20;

fn empty_request(revision: u64) -> NarwhalGripVisibilityRequest {
    NarwhalGripVisibilityRequest {
        revision,
        pane: 0,
        print_pane: 0,
        flags: 0,
        reserved: 0,
        prev_selection_ptr: ptr::null(),
        prev_selection_len: 0,
        selection_ptr: ptr::null(),
        selection_len: 0,
        explicit_ptr: ptr::null(),
        explicit_len: 0,
        suppressed_ptr: ptr::null(),
        suppressed_len: 0,
        selected_grips_ptr: ptr::null(),
        selected_grips_len: 0,
        rows_ptr: ptr::null(),
        rows_len: 0,
        out_shown_ptr: ptr::null_mut(),
        out_shown_cap: 0,
        out_suppressed_ptr: ptr::null_mut(),
        out_suppressed_cap: 0,
        out_retained_grips_ptr: ptr::null_mut(),
        out_retained_grips_cap: 0,
        out_row_classes_ptr: ptr::null_mut(),
        out_row_classes_cap: 0,
    }
}

#[test]
fn single_selection_auto_grip_and_multi_or_empty_selection_controls() {
    // Explicit={A}, selection={B}, suppressed={} -> shown={A, B}
    let mut state = GripVisibilityState::new();
    let plan = state
        .update(&[ID_B], &[ID_A], &[], &[], Some(PANE_Q), None, 1)
        .expect("single selection update");
    assert_eq!(plan.shown_ids, vec![ID_A, ID_B]);
    assert!(plan.suppressed_ids.is_empty());

    // Selection={B, C} -> shown={A} (auto-grip applies ONLY when selection.len() == 1)
    let plan_multi = state
        .update(&[ID_B, ID_C], &[ID_A], &[], &[], Some(PANE_Q), None, 2)
        .expect("multi selection update");
    assert_eq!(plan_multi.shown_ids, vec![ID_A]);

    // Empty selection -> shown={A}
    let plan_empty = state
        .update(&[], &[ID_A], &[], &[], Some(PANE_Q), None, 3)
        .expect("empty selection update");
    assert_eq!(plan_empty.shown_ids, vec![ID_A]);

    // Duplicate single ID in selection_ids still counts as 1 unique selected object.
    let plan_dup = state
        .update(&[ID_B, ID_B], &[ID_A], &[], &[], Some(PANE_Q), None, 4)
        .expect("duplicate single selection");
    assert_eq!(plan_dup.shown_ids, vec![ID_A, ID_B]);
}

#[test]
fn stable_selection_suppression_persists_and_resets_on_selection_change() {
    let mut state = GripVisibilityState::new();

    // Select B -> shown={A, B}
    let p1 = state
        .update(&[ID_B], &[ID_A], &[], &[], None, None, 1)
        .expect("select B");
    assert_eq!(p1.shown_ids, vec![ID_A, ID_B]);

    // With stable selection B, suppress B -> stays absent: shown={A}
    let p2 = state
        .update(&[ID_B], &[ID_A], &[ID_B], &[], None, None, 2)
        .expect("suppress B while stable");
    assert_eq!(p2.shown_ids, vec![ID_A]);
    assert_eq!(p2.suppressed_ids, vec![ID_B]);

    // Still stable selection B with suppression -> stays absent
    let p3 = state
        .update(&[ID_B], &[ID_A], &[ID_B], &[], None, None, 3)
        .expect("stay suppressed");
    assert_eq!(p3.shown_ids, vec![ID_A]);
    assert_eq!(p3.suppressed_ids, vec![ID_B]);

    // Change selection to C -> resets suppression, shows {A, C}
    let p4 = state
        .update(&[ID_C], &[ID_A], &[ID_B], &[], None, None, 4)
        .expect("change selection to C");
    assert_eq!(p4.shown_ids, vec![ID_A, ID_C]);
    assert!(p4.suppressed_ids.is_empty());

    // Change selection back to B -> suppression was reset, B is restored: shown={A, B}
    let p5 = state
        .update(&[ID_B], &[ID_A], &[], &[], None, None, 5)
        .expect("reselect B");
    assert_eq!(p5.shown_ids, vec![ID_A, ID_B]);
    assert!(p5.suppressed_ids.is_empty());
}

#[test]
fn visible_grip_pruning_retains_only_grips_of_shown_objects() {
    let mut state = GripVisibilityState::new();
    let selected_grips = [GripKey::new(ID_B, 0), GripKey::new(ID_A, 1)];

    // Selection={B, C} -> shown={A}; only (A, 1) is retained.
    let plan = state
        .update(&[ID_B, ID_C], &[ID_A], &[], &selected_grips, None, None, 1)
        .expect("prune hidden grips");
    assert_eq!(plan.shown_ids, vec![ID_A]);
    assert_eq!(plan.retained_selected_grips, vec![GripKey::new(ID_A, 1)]);
}

#[test]
fn print_pane_suppresses_jobs_only_in_matching_pane_and_classifies_markers() {
    let mut state = GripVisibilityState::new();
    let selected_grips = [GripKey::new(ID_A, 1)];
    let rows = [
        PointRowInput::DocumentPoint,
        PointRowInput::ControlPoint(GripKey::new(ID_A, 0)),
        PointRowInput::ControlPoint(GripKey::new(ID_A, 1)),
        PointRowInput::ControlPoint(GripKey::new(ID_B, 2)),
    ];

    // Pane P == print_pane P -> suppressed, no marker job classes emitted.
    let plan_p = state
        .update_with_rows(
            &[ID_B],
            &[ID_A],
            &[],
            &selected_grips,
            &rows,
            Some(PANE_P),
            Some(PANE_P),
            1,
        )
        .expect("print pane P");
    assert!(plan_p.print_pane_suppressed);
    assert!(plan_p.row_classes.is_empty());

    // Pane Q != print_pane P -> not suppressed; rows classified accurately.
    let plan_q = state
        .update_with_rows(
            &[ID_B],
            &[ID_A],
            &[],
            &selected_grips,
            &rows,
            Some(PANE_Q),
            Some(PANE_P),
            2,
        )
        .expect("non-print pane Q");
    assert!(!plan_q.print_pane_suppressed);
    assert_eq!(
        plan_q.row_classes,
        vec![
            MarkerClass::DefaultPoint,
            MarkerClass::ControlPoint,
            MarkerClass::ActiveControlPoint,
            MarkerClass::ControlPoint,
        ]
    );
    assert_eq!(MarkerClass::DefaultPoint.pointdisplay_style_code(), 4);
    assert_eq!(MarkerClass::ControlPoint.pointdisplay_style_code(), 1);
    assert_eq!(MarkerClass::ActiveControlPoint.pointdisplay_style_code(), 2);
}

#[test]
fn object_ids_are_independent_of_utf8_display_labels() {
    // Assign opaque IDs to arbitrary UTF-8 labels including "曲線 λ".
    let mut label_to_id: BTreeMap<&str, u64> = BTreeMap::new();
    label_to_id.insert("曲線 λ", 9_001);
    label_to_id.insert("curve_ascii", 42);
    let id_utf8 = label_to_id["曲線 λ"];
    let id_ascii = label_to_id["curve_ascii"];

    let mut state = GripVisibilityState::new();
    let grips = [GripKey::new(id_utf8, 3)];
    let rows = [
        PointRowInput::ControlPoint(GripKey::new(id_utf8, 2)),
        PointRowInput::ControlPoint(GripKey::new(id_utf8, 3)),
        PointRowInput::DocumentPoint,
    ];
    let plan = state
        .update_with_rows(&[id_utf8], &[id_ascii], &[], &grips, &rows, None, None, 1)
        .expect("utf8 label id independence");
    assert_eq!(plan.shown_ids, vec![id_ascii, id_utf8]);
    assert_eq!(plan.retained_selected_grips, vec![GripKey::new(id_utf8, 3)]);
    assert_eq!(
        plan.row_classes,
        vec![
            MarkerClass::ControlPoint,
            MarkerClass::ActiveControlPoint,
            MarkerClass::DefaultPoint,
        ]
    );
}

#[test]
fn deletion_and_document_replacement_do_not_preserve_hidden_drag_targets() {
    let mut state = GripVisibilityState::new();

    // Object B is selected and grip (B, 0) is active.
    let p1 = state
        .update(&[ID_B], &[], &[], &[GripKey::new(ID_B, 0)], None, None, 1)
        .expect("initial active grip");
    assert_eq!(p1.shown_ids, vec![ID_B]);
    assert_eq!(p1.retained_selected_grips, vec![GripKey::new(ID_B, 0)]);

    // Object B is deleted or document replaced: neither explicit nor selected contains B.
    let p2 = state
        .update(&[], &[], &[], &[GripKey::new(ID_B, 0)], None, None, 2)
        .expect("after deletion / document replacement");
    assert!(p2.shown_ids.is_empty());
    assert!(p2.retained_selected_grips.is_empty());
}

#[test]
fn stale_revision_and_reserved_fields_fail_closed_without_mutation() {
    let mut state = GripVisibilityState::new();
    let _ = state
        .update(&[ID_B], &[ID_A], &[], &[], None, None, 10)
        .expect("rev 10");

    let err = state
        .update(&[ID_C], &[], &[], &[], None, None, 9)
        .expect_err("stale revision must fail");
    assert_eq!(
        err,
        UiError::StaleRevision {
            provided: 9,
            current: 10
        }
    );
    // State must remain unchanged after error.
    assert_eq!(state.last_revision(), Some(10));
    assert!(state.last_selection().contains(&ID_B));
    assert!(!state.last_selection().contains(&ID_C));

    let bad_grip = GripKey {
        object_id: ID_A,
        grip_index: 0,
        reserved: 1,
    };
    let err_res = state
        .update(&[ID_B], &[ID_A], &[], &[bad_grip], None, None, 11)
        .expect_err("nonzero reserved must fail");
    assert_eq!(
        err_res,
        UiError::NonZeroReserved {
            field: "selected_grips.reserved",
            value: 1
        }
    );
    assert_eq!(state.last_revision(), Some(10));
}

#[test]
fn c_abi_null_pointers_bad_sizes_overlap_and_short_capacity_leave_no_partial_snapshot() {
    assert_eq!(narwhal_ui_grip_visibility_abi(), 1);

    unsafe {
        // Null out_handle rejected.
        assert_eq!(
            narwhal_ui_grip_visibility_create(ptr::null_mut()),
            STATUS_ERR_ARG
        );
        // Zero handle destroy rejected.
        assert_eq!(narwhal_ui_grip_visibility_destroy(0), STATUS_ERR_ARG);

        let mut handle: u64 = 0;
        assert_eq!(narwhal_ui_grip_visibility_create(&mut handle), STATUS_OK);
        assert_ne!(handle, 0);

        // Null request or output rejected.
        let req = empty_request(1);
        let mut reply = NarwhalGripVisibilityReply::default();
        assert_eq!(
            narwhal_ui_grip_visibility_update(
                handle,
                ptr::null(),
                std::mem::size_of::<NarwhalGripVisibilityRequest>(),
                &mut reply,
                std::mem::size_of::<NarwhalGripVisibilityReply>(),
            ),
            STATUS_ERR_ARG
        );
        assert_eq!(
            narwhal_ui_grip_visibility_update(
                handle,
                &req,
                std::mem::size_of::<NarwhalGripVisibilityRequest>(),
                ptr::null_mut(),
                std::mem::size_of::<NarwhalGripVisibilityReply>(),
            ),
            STATUS_ERR_ARG
        );
        // Wrong byte sizes rejected.
        assert_eq!(
            narwhal_ui_grip_visibility_update(
                handle,
                &req,
                std::mem::size_of::<NarwhalGripVisibilityRequest>() - 1,
                &mut reply,
                std::mem::size_of::<NarwhalGripVisibilityReply>(),
            ),
            STATUS_ERR_ARG
        );

        // Overlapping input/output buffers rejected without writing output.
        let mut shared_ids = [ID_A, ID_B];
        let mut overlap_req = empty_request(1);
        overlap_req.explicit_ptr = shared_ids.as_ptr();
        overlap_req.explicit_len = shared_ids.len();
        overlap_req.out_shown_ptr = shared_ids.as_mut_ptr();
        overlap_req.out_shown_cap = shared_ids.len();
        assert_eq!(
            narwhal_ui_grip_visibility_update(
                handle,
                &overlap_req,
                std::mem::size_of::<NarwhalGripVisibilityRequest>(),
                &mut reply,
                std::mem::size_of::<NarwhalGripVisibilityReply>(),
            ),
            STATUS_ERR_ARG
        );
        assert_eq!(shared_ids, [ID_A, ID_B]);

        // Short output capacity must leave ALL output buffers untouched (sentinel check)
        // and must NOT mutate handle revision/state.
        let sel = [ID_B];
        let exp = [ID_A];
        let grips = [GripKey::new(ID_A, 1), GripKey::new(ID_B, 0)];
        let rows = [
            NarwhalPointRowInput {
                kind: ROW_KIND_DOCUMENT_POINT,
                grip_index: 0,
                object_id: 0,
            },
            NarwhalPointRowInput {
                kind: ROW_KIND_CONTROL_POINT,
                grip_index: 1,
                object_id: ID_A,
            },
        ];

        const SENTINEL_U64: u64 = 0xDEAD_BEEF_CAFE_BABE;
        const SENTINEL_U8: u8 = 0xA5;
        let sentinel_grip = GripKey {
            object_id: SENTINEL_U64,
            grip_index: 99,
            reserved: 0,
        };

        let mut out_shown = [SENTINEL_U64; 4];
        let mut out_sup = [SENTINEL_U64; 4];
        let mut out_grips = [sentinel_grip; 4];
        let mut out_classes = [SENTINEL_U8; 1]; // Intentionally too short (needs 2)

        let mut short_req = empty_request(5);
        short_req.flags = FLAG_HAS_PANE | FLAG_HAS_PRINT_PANE;
        short_req.pane = PANE_Q;
        short_req.print_pane = PANE_P;
        short_req.selection_ptr = sel.as_ptr();
        short_req.selection_len = sel.len();
        short_req.explicit_ptr = exp.as_ptr();
        short_req.explicit_len = exp.len();
        short_req.selected_grips_ptr = grips.as_ptr();
        short_req.selected_grips_len = grips.len();
        short_req.rows_ptr = rows.as_ptr();
        short_req.rows_len = rows.len();
        short_req.out_shown_ptr = out_shown.as_mut_ptr();
        short_req.out_shown_cap = out_shown.len();
        short_req.out_suppressed_ptr = out_sup.as_mut_ptr();
        short_req.out_suppressed_cap = out_sup.len();
        short_req.out_retained_grips_ptr = out_grips.as_mut_ptr();
        short_req.out_retained_grips_cap = out_grips.len();
        short_req.out_row_classes_ptr = out_classes.as_mut_ptr();
        short_req.out_row_classes_cap = out_classes.len();

        assert_eq!(
            narwhal_ui_grip_visibility_update(
                handle,
                &short_req,
                std::mem::size_of::<NarwhalGripVisibilityRequest>(),
                &mut reply,
                std::mem::size_of::<NarwhalGripVisibilityReply>(),
            ),
            STATUS_ERR_SHORT
        );
        // Reply reports required sizes...
        assert_eq!(reply.shown_len, 2);
        assert_eq!(reply.suppressed_len, 0);
        assert_eq!(reply.retained_grips_len, 2);
        assert_eq!(reply.row_classes_len, 2);
        // ...while EVERY output buffer remains byte-for-byte untouched!
        assert_eq!(out_shown, [SENTINEL_U64; 4]);
        assert_eq!(out_sup, [SENTINEL_U64; 4]);
        assert_eq!(out_grips, [sentinel_grip; 4]);
        assert_eq!(out_classes, [SENTINEL_U8; 1]);

        // Because STATUS_ERR_SHORT did not mutate state, revision 4 is still valid!
        let mut out_classes_ok = [SENTINEL_U8; 2];
        let mut ok_req = short_req;
        ok_req.revision = 4;
        ok_req.out_row_classes_ptr = out_classes_ok.as_mut_ptr();
        ok_req.out_row_classes_cap = out_classes_ok.len();
        assert_eq!(
            narwhal_ui_grip_visibility_update(
                handle,
                &ok_req,
                std::mem::size_of::<NarwhalGripVisibilityRequest>(),
                &mut reply,
                std::mem::size_of::<NarwhalGripVisibilityReply>(),
            ),
            STATUS_OK
        );
        assert_eq!(reply.revision, 4);
        assert_eq!(reply.print_pane_suppressed, 0);
        assert_eq!(&out_shown[..reply.shown_len], &[ID_A, ID_B]);
        assert_eq!(
            &out_grips[..reply.retained_grips_len],
            &[GripKey::new(ID_A, 1), GripKey::new(ID_B, 0)]
        );
        assert_eq!(
            &out_classes_ok[..reply.row_classes_len],
            &[
                MarkerClass::DefaultPoint as u8,
                MarkerClass::ActiveControlPoint as u8,
            ]
        );

        // Stale revision now rejected.
        let mut stale_req = ok_req;
        stale_req.revision = 3;
        assert_eq!(
            narwhal_ui_grip_visibility_update(
                handle,
                &stale_req,
                std::mem::size_of::<NarwhalGripVisibilityRequest>(),
                &mut reply,
                std::mem::size_of::<NarwhalGripVisibilityReply>(),
            ),
            STATUS_ERR_STALE
        );

        // FLAG_SEED_PREV_SELECTION round-trip (host sync when PointsOff ran externally).
        let prev = [ID_B];
        let sup = [ID_B];
        let mut seed_req = empty_request(5);
        seed_req.flags = FLAG_SEED_PREV_SELECTION;
        seed_req.prev_selection_ptr = prev.as_ptr();
        seed_req.prev_selection_len = prev.len();
        seed_req.selection_ptr = sel.as_ptr();
        seed_req.selection_len = sel.len();
        seed_req.explicit_ptr = exp.as_ptr();
        seed_req.explicit_len = exp.len();
        seed_req.suppressed_ptr = sup.as_ptr();
        seed_req.suppressed_len = sup.len();
        seed_req.out_shown_ptr = out_shown.as_mut_ptr();
        seed_req.out_shown_cap = out_shown.len();
        seed_req.out_suppressed_ptr = out_sup.as_mut_ptr();
        seed_req.out_suppressed_cap = out_sup.len();
        assert_eq!(
            narwhal_ui_grip_visibility_update(
                handle,
                &seed_req,
                std::mem::size_of::<NarwhalGripVisibilityRequest>(),
                &mut reply,
                std::mem::size_of::<NarwhalGripVisibilityReply>(),
            ),
            STATUS_OK
        );
        assert_eq!(&out_shown[..reply.shown_len], &[ID_A]);
        assert_eq!(&out_sup[..reply.suppressed_len], &[ID_B]);

        assert_eq!(narwhal_ui_grip_visibility_destroy(handle), STATUS_OK);
        // Double destroy returns stale.
        assert_eq!(narwhal_ui_grip_visibility_destroy(handle), STATUS_ERR_STALE);
    }
}
