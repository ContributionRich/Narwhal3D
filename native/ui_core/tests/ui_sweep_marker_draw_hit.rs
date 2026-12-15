//! Independent literal controls and C ABI safety tests for sweep marker
//! draw/hit snapshots (#828).

use narwhal_ui_core::ui_sweep_marker_draw_hit::{
    marker_hit, narwhal_ui_sweep_marker_abi, narwhal_ui_sweep_marker_create,
    narwhal_ui_sweep_marker_destroy, narwhal_ui_sweep_marker_hit, narwhal_ui_sweep_marker_snapshot,
    sweep_marker_snapshot, MarkerHit, NarwhalSweepMarkerDrawItem, NarwhalSweepMarkerGuideInput,
    NarwhalSweepMarkerHitReply, NarwhalSweepMarkerHitRequest, NarwhalSweepMarkerReply,
    NarwhalSweepMarkerRequest, ProjectedGuideInput, SweepMarkerStore, UiError,
    GUIDE_FLAG_ANCHOR_VALID, GUIDE_FLAG_TIP_VALID, HIT_KIND_MODIFIER_REFUSAL, HIT_KIND_NONE,
    HIT_KIND_ONE, HIT_KIND_OVERLAP, ITEM_FLAG_HAS_DIRECTION, MOD_CTRL, MOD_SHIFT, STATUS_ERR_ARG,
    STATUS_ERR_BOUND, STATUS_ERR_SHORT, STATUS_ERR_STALE, STATUS_OK,
};
use std::mem::size_of;

fn assert_close(actual: f64, expected: f64, eps: f64) {
    assert!(
        (actual - expected).abs() <= eps,
        "expected {expected}, got {actual} (diff {})",
        (actual - expected).abs()
    );
}

#[test]
fn literal_control_scale_1_and_scale_2_geometry() {
    let guides = vec![ProjectedGuideInput {
        anchor: [100.0, 50.0],
        anchor_valid: true,
        tip: [110.0, 50.0],
        tip_valid: true,
        label: "1".to_string(),
    }];

    // Scale = 1:
    // direction=(1,0), shaft=(100,50)->(124,50), arrowheads=(117,54),(117,46),
    // marker rect=(94,44,106,56), text=(109,59).
    let snap1 = sweep_marker_snapshot(&guides, 1.0, 10, 20, 1, 1).expect("scale=1 snapshot");
    assert_eq!(snap1.revision, 1);
    assert_eq!(snap1.markers.len(), 1);
    let m1 = &snap1.markers[0];
    assert_eq!(m1.index, 0);
    assert!(m1.has_direction);
    assert_close(m1.dx, 1.0, 1e-12);
    assert_close(m1.dy, 0.0, 1e-12);
    assert_eq!(m1.shaft, Some([[100.0, 50.0], [124.0, 50.0]]));
    assert_eq!(
        m1.arrowheads,
        Some([
            [[124.0, 50.0], [117.0, 54.0]],
            [[124.0, 50.0], [117.0, 46.0]]
        ])
    );
    assert_eq!(m1.rect, [94.0, 44.0, 106.0, 56.0]);
    assert_eq!(m1.text_pos, [109.0, 59.0]);
    assert_close(m1.text_size, 13.0, 1e-12);
    assert_close(m1.hit_radius, 12.0, 1e-12);
    assert_eq!(
        snap1.line_vertices,
        vec![
            [100.0, 50.0],
            [124.0, 50.0],
            [124.0, 50.0],
            [117.0, 54.0],
            [124.0, 50.0],
            [117.0, 46.0],
        ]
    );

    // Scale = 2:
    // shaft tip=(148,50), rect=(88,38,112,62), text=(118,68).
    let snap2 = sweep_marker_snapshot(&guides, 2.0, 10, 20, 1, 2).expect("scale=2 snapshot");
    assert_eq!(snap2.markers.len(), 1);
    let m2 = &snap2.markers[0];
    assert_eq!(m2.shaft, Some([[100.0, 50.0], [148.0, 50.0]]));
    assert_eq!(
        m2.arrowheads,
        Some([
            [[148.0, 50.0], [134.0, 58.0]],
            [[148.0, 50.0], [134.0, 42.0]]
        ])
    );
    assert_eq!(m2.rect, [88.0, 38.0, 112.0, 62.0]);
    assert_eq!(m2.text_pos, [118.0, 68.0]);
    assert_close(m2.text_size, 26.0, 1e-12);
    assert_close(m2.hit_radius, 24.0, 1e-12);

    // DrawList integration check (lines, rect, text)
    let dl = snap1
        .to_draw_list(800, 600, 1, 0, [1.0, 0.5, 0.0, 1.0])
        .expect("draw list from snapshot");
    let bytes = dl.finish().expect("finish draw list");
    assert!(!bytes.is_empty());
}

#[test]
fn closed_circle_hit_boundary_exact() {
    let guides = vec![ProjectedGuideInput {
        anchor: [100.0, 50.0],
        anchor_valid: true,
        tip: [110.0, 50.0],
        tip_valid: true,
        label: "0".to_string(),
    }];
    let snap = sweep_marker_snapshot(&guides, 1.0, 1, 1, 1, 1).expect("snapshot");

    // Exact boundary (radius = 12): (112, 50) hits.
    assert_eq!(
        marker_hit(&snap, snap.revision, [112.0, 50.0], 0),
        Ok(MarkerHit::One(0))
    );
    // Just outside (12.01): misses.
    assert_eq!(
        marker_hit(&snap, snap.revision, [112.01, 50.0], 0),
        Ok(MarkerHit::None)
    );
    // Corner of bounding box (112, 62) has distance sqrt(288) > 12: must miss (circle, not box!).
    assert_eq!(
        marker_hit(&snap, snap.revision, [112.0, 62.0], 0),
        Ok(MarkerHit::None)
    );
}

#[test]
fn coincident_markers_return_overlap_never_first_match() {
    let guides = vec![
        ProjectedGuideInput {
            anchor: [100.0, 50.0],
            anchor_valid: true,
            tip: [110.0, 50.0],
            tip_valid: true,
            label: "A".to_string(),
        },
        ProjectedGuideInput {
            anchor: [100.0, 50.0],
            anchor_valid: true,
            tip: [100.0, 60.0],
            tip_valid: true,
            label: "B".to_string(),
        },
    ];
    let snap = sweep_marker_snapshot(&guides, 1.0, 1, 1, 1, 1).expect("snapshot");
    assert_eq!(
        marker_hit(&snap, snap.revision, [100.0, 50.0], 0),
        Ok(MarkerHit::Overlap)
    );
    // Also overlapping within shared radius (marker 0 at 100,50; marker 1 at 110,50; click at 105,50)
    let nearby = vec![
        ProjectedGuideInput {
            anchor: [100.0, 50.0],
            anchor_valid: true,
            tip: [110.0, 50.0],
            tip_valid: true,
            label: "A".to_string(),
        },
        ProjectedGuideInput {
            anchor: [110.0, 50.0],
            anchor_valid: true,
            tip: [120.0, 50.0],
            tip_valid: true,
            label: "B".to_string(),
        },
    ];
    let snap_near = sweep_marker_snapshot(&nearby, 1.0, 1, 1, 2, 1).expect("snapshot");
    assert_eq!(
        marker_hit(&snap_near, snap_near.revision, [105.0, 50.0], 0),
        Ok(MarkerHit::Overlap)
    );
}

#[test]
fn shift_or_ctrl_returns_modifier_refusal() {
    let guides = vec![ProjectedGuideInput {
        anchor: [100.0, 50.0],
        anchor_valid: true,
        tip: [110.0, 50.0],
        tip_valid: true,
        label: "1".to_string(),
    }];
    let snap = sweep_marker_snapshot(&guides, 1.0, 1, 1, 1, 1).expect("snapshot");
    assert_eq!(
        marker_hit(&snap, snap.revision, [100.0, 50.0], MOD_SHIFT),
        Ok(MarkerHit::ModifierRefusal)
    );
    assert_eq!(
        marker_hit(&snap, snap.revision, [100.0, 50.0], MOD_CTRL),
        Ok(MarkerHit::ModifierRefusal)
    );
    assert_eq!(
        marker_hit(&snap, snap.revision, [100.0, 50.0], MOD_SHIFT | MOD_CTRL),
        Ok(MarkerHit::ModifierRefusal)
    );
    // Unknown modifier bits are rejected.
    assert_eq!(
        marker_hit(&snap, snap.revision, [100.0, 50.0], 1 << 4),
        Err(UiError::InvalidModifiers)
    );
}

#[test]
fn invalid_tip_retains_marker_with_zero_dir_and_invalid_anchor_emits_none() {
    let guides = vec![
        // Index 0: invalid anchor -> omitted
        ProjectedGuideInput {
            anchor: [0.0, 0.0],
            anchor_valid: false,
            tip: [10.0, 10.0],
            tip_valid: true,
            label: "skip".to_string(),
        },
        // Index 1: valid anchor, invalid tip -> retained with zero direction, no shaft/arrowheads
        ProjectedGuideInput {
            anchor: [200.0, 80.0],
            anchor_valid: true,
            tip: [f64::NAN, f64::INFINITY],
            tip_valid: false,
            label: "断面 λ".to_string(),
        },
        // Index 2: valid anchor, degenerate tip (length <= 1e-6) -> zero direction
        ProjectedGuideInput {
            anchor: [300.0, 80.0],
            anchor_valid: true,
            tip: [300.0 + 1e-7, 80.0],
            tip_valid: true,
            label: "deg".to_string(),
        },
    ];
    let snap = sweep_marker_snapshot(&guides, 1.0, 1, 1, 1, 1).expect("snapshot");
    assert_eq!(snap.markers.len(), 2);
    assert!(snap.line_vertices.is_empty());

    let m = &snap.markers[0];
    assert_eq!(m.index, 1);
    assert_eq!(m.x, 200.0);
    assert_eq!(m.y, 80.0);
    assert_eq!(m.dx, 0.0);
    assert_eq!(m.dy, 0.0);
    assert!(!m.has_direction);
    assert!(m.shaft.is_none());
    assert!(m.arrowheads.is_none());
    assert_eq!(m.rect, [194.0, 74.0, 206.0, 86.0]);
    assert_eq!(m.text_pos, [209.0, 89.0]);
    assert_eq!(m.label.as_bytes(), "断面 λ".as_bytes());

    // Clicking marker at (200, 80) returns original guide index 1!
    assert_eq!(
        marker_hit(&snap, snap.revision, [200.0, 80.0], 0),
        Ok(MarkerHit::One(1))
    );

    let m2 = &snap.markers[1];
    assert_eq!(m2.index, 2);
    assert!(!m2.has_direction);
    assert_eq!(m2.dx, 0.0);
    assert_eq!(m2.dy, 0.0);
}

#[test]
fn stale_revision_context_change_and_empty_guides_clear_cache() {
    let mut store = SweepMarkerStore::new();
    let guides = vec![ProjectedGuideInput {
        anchor: [100.0, 50.0],
        anchor_valid: true,
        tip: [110.0, 50.0],
        tip_valid: true,
        label: "断面 λ".to_string(),
    }];

    let s1 = store
        .sweep_marker_snapshot(&guides, 1.0, 10, 20, 1, 1)
        .expect("s1");
    assert_eq!(s1.revision, 1);
    assert_eq!(
        store.marker_hit_checked(s1.revision, 10, 20, 1, 1, [100.0, 50.0], 0),
        Ok(MarkerHit::One(0))
    );

    // Pane change rejected
    assert_eq!(
        store.marker_hit_checked(s1.revision, 11, 20, 1, 1, [100.0, 50.0], 0),
        Err(UiError::ContextMismatch)
    );
    // Command change rejected
    assert_eq!(
        store.marker_hit_checked(s1.revision, 10, 21, 1, 1, [100.0, 50.0], 0),
        Err(UiError::ContextMismatch)
    );
    // Guides revision change rejected
    assert_eq!(
        store.marker_hit_checked(s1.revision, 10, 20, 2, 1, [100.0, 50.0], 0),
        Err(UiError::ContextMismatch)
    );
    // View revision change rejected
    assert_eq!(
        store.marker_hit_checked(s1.revision, 10, 20, 1, 2, [100.0, 50.0], 0),
        Err(UiError::ContextMismatch)
    );

    // Publish revision 2 -> revision 1 is now stale
    let s2 = store
        .sweep_marker_snapshot(&guides, 2.0, 10, 20, 1, 2)
        .expect("s2");
    assert_eq!(s2.revision, 2);
    assert_eq!(
        store.marker_hit(s1.revision, [100.0, 50.0], 0),
        Err(UiError::StaleRevision)
    );
    assert_eq!(
        store.marker_hit_checked(s2.revision, 10, 20, 1, 2, [124.0, 50.0], 0),
        Ok(MarkerHit::One(0))
    );

    // Empty guides clear cache -> s2 is now stale
    let empty = store
        .sweep_marker_snapshot(&[], 2.0, 10, 20, 2, 2)
        .expect("empty");
    assert_eq!(empty.revision, 0);
    assert!(store.current().is_none());
    assert_eq!(
        store.marker_hit(s2.revision, [100.0, 50.0], 0),
        Err(UiError::StaleRevision)
    );
    assert_eq!(
        store.marker_hit(0, [100.0, 50.0], 0),
        Err(UiError::StaleRevision)
    );
}

#[test]
fn c_abi_roundtrip_utf8_and_short_capacity_leaves_zero_partial_snapshot() {
    assert_eq!(narwhal_ui_sweep_marker_abi(), 1);
    let mut handle: u64 = 0;
    assert_eq!(
        unsafe { narwhal_ui_sweep_marker_create(&mut handle) },
        STATUS_OK
    );
    assert_ne!(handle, 0);

    let label = "断面 λ";
    let label_bytes = label.as_bytes();
    let req = NarwhalSweepMarkerRequest {
        scale: 1.0,
        pane_id: 7,
        command_id: 99,
        guides_revision: 3,
        view_revision: 5,
    };
    let guides = [NarwhalSweepMarkerGuideInput {
        anchor_x: 100.0,
        anchor_y: 50.0,
        tip_x: 110.0,
        tip_y: 50.0,
        label_off: 0,
        label_len: label_bytes.len() as u32,
        flags: GUIDE_FLAG_ANCHOR_VALID | GUIDE_FLAG_TIP_VALID,
        reserved: 0,
    }];

    // First call with intentionally short output capacities + sentinel fills:
    // must return STATUS_ERR_SHORT, write needed counts to reply with revision=0,
    // leave sentinel buffers 100% untouched, and NOT commit any snapshot to handle.
    let mut reply = NarwhalSweepMarkerReply::default();
    let sentinel_item = NarwhalSweepMarkerDrawItem {
        index: 0xDEAD_BEEF,
        x: -999.0,
        ..Default::default()
    };
    let mut short_markers = [sentinel_item; 1];
    let mut short_lines = [-777.0_f64; 4]; // needs 6 vertices (12 f64s), only capacity 2
    let mut short_labels = [0xAA_u8; 2]; // needs label_bytes.len() > 2

    let st = unsafe {
        narwhal_ui_sweep_marker_snapshot(
            handle,
            &req,
            size_of::<NarwhalSweepMarkerRequest>(),
            guides.as_ptr(),
            guides.len(),
            label_bytes.as_ptr(),
            label_bytes.len(),
            &mut reply,
            size_of::<NarwhalSweepMarkerReply>(),
            short_markers.as_mut_ptr(),
            1,
            short_lines.as_mut_ptr(),
            2, // too small (needs 6)
            short_labels.as_mut_ptr(),
            short_labels.len(), // too small
        )
    };
    assert_eq!(st, STATUS_ERR_SHORT);
    assert_eq!(reply.revision, 0);
    assert_eq!(reply.marker_count, 1);
    assert_eq!(reply.line_vertex_count, 6);
    assert_eq!(reply.labels_byte_len, label_bytes.len() as u64);
    // Verify ZERO partial snapshot written:
    assert_eq!(short_markers[0].index, 0xDEAD_BEEF);
    assert_eq!(short_markers[0].x, -999.0);
    assert_eq!(short_lines, [-777.0_f64; 4]);
    assert_eq!(short_labels, [0xAA_u8; 2]);

    // Verify handle still has no committed snapshot (hit must fail STALE):
    let hit_req_stale = NarwhalSweepMarkerHitRequest {
        snapshot_revision: 1,
        pane_id: 7,
        command_id: 99,
        guides_revision: 3,
        view_revision: 5,
        pointer_x: 100.0,
        pointer_y: 50.0,
        modifiers: 0,
        reserved: 0,
    };
    let mut hit_reply = NarwhalSweepMarkerHitReply {
        kind: 99,
        reserved: 99,
        index: 99,
    };
    assert_eq!(
        unsafe {
            narwhal_ui_sweep_marker_hit(
                handle,
                &hit_req_stale,
                size_of::<NarwhalSweepMarkerHitRequest>(),
                &mut hit_reply,
                size_of::<NarwhalSweepMarkerHitReply>(),
            )
        },
        STATUS_ERR_STALE
    );
    assert_eq!(hit_reply.kind, 99); // untouched on error

    // Now allocate exact capacities and succeed:
    let mut out_markers = vec![NarwhalSweepMarkerDrawItem::default(); reply.marker_count as usize];
    let mut out_lines = vec![0.0_f64; (reply.line_vertex_count as usize) * 2];
    let mut out_labels = vec![0_u8; reply.labels_byte_len as usize];
    let st_ok = unsafe {
        narwhal_ui_sweep_marker_snapshot(
            handle,
            &req,
            size_of::<NarwhalSweepMarkerRequest>(),
            guides.as_ptr(),
            guides.len(),
            label_bytes.as_ptr(),
            label_bytes.len(),
            &mut reply,
            size_of::<NarwhalSweepMarkerReply>(),
            out_markers.as_mut_ptr(),
            out_markers.len(),
            out_lines.as_mut_ptr(),
            reply.line_vertex_count as usize,
            out_labels.as_mut_ptr(),
            out_labels.len(),
        )
    };
    assert_eq!(st_ok, STATUS_OK);
    assert_eq!(reply.revision, 1);
    assert_eq!(out_markers[0].flags, ITEM_FLAG_HAS_DIRECTION);
    assert_eq!(out_markers[0].rect, [94.0, 44.0, 106.0, 56.0]);
    assert_eq!(out_markers[0].text_x, 109.0);
    assert_eq!(out_markers[0].text_y, 59.0);
    assert_eq!(
        &out_labels[out_markers[0].label_off as usize
            ..(out_markers[0].label_off + out_markers[0].label_len) as usize],
        label_bytes
    );
    assert_eq!(
        out_lines,
        vec![100.0, 50.0, 124.0, 50.0, 124.0, 50.0, 117.0, 54.0, 124.0, 50.0, 117.0, 46.0]
    );

    // Hit test via C ABI:
    let mut hit_req = hit_req_stale;
    hit_req.snapshot_revision = reply.revision;
    hit_req.pointer_x = 112.0;
    hit_req.pointer_y = 50.0;
    assert_eq!(
        unsafe {
            narwhal_ui_sweep_marker_hit(
                handle,
                &hit_req,
                size_of::<NarwhalSweepMarkerHitRequest>(),
                &mut hit_reply,
                size_of::<NarwhalSweepMarkerHitReply>(),
            )
        },
        STATUS_OK
    );
    assert_eq!(hit_reply.kind, HIT_KIND_ONE);
    assert_eq!(hit_reply.index, 0);

    // Miss at 112.01:
    hit_req.pointer_x = 112.01;
    assert_eq!(
        unsafe {
            narwhal_ui_sweep_marker_hit(
                handle,
                &hit_req,
                size_of::<NarwhalSweepMarkerHitRequest>(),
                &mut hit_reply,
                size_of::<NarwhalSweepMarkerHitReply>(),
            )
        },
        STATUS_OK
    );
    assert_eq!(hit_reply.kind, HIT_KIND_NONE);

    // Modifier refusal:
    hit_req.pointer_x = 100.0;
    hit_req.modifiers = MOD_SHIFT;
    assert_eq!(
        unsafe {
            narwhal_ui_sweep_marker_hit(
                handle,
                &hit_req,
                size_of::<NarwhalSweepMarkerHitRequest>(),
                &mut hit_reply,
                size_of::<NarwhalSweepMarkerHitReply>(),
            )
        },
        STATUS_OK
    );
    assert_eq!(hit_reply.kind, HIT_KIND_MODIFIER_REFUSAL);

    // Overlap via C ABI:
    let two_guides = [guides[0], guides[0]];
    let mut two_markers = vec![NarwhalSweepMarkerDrawItem::default(); 2];
    let mut two_lines = vec![0.0_f64; 24];
    let mut two_labels = vec![0_u8; label_bytes.len() * 2];
    assert_eq!(
        unsafe {
            narwhal_ui_sweep_marker_snapshot(
                handle,
                &req,
                size_of::<NarwhalSweepMarkerRequest>(),
                two_guides.as_ptr(),
                two_guides.len(),
                label_bytes.as_ptr(),
                label_bytes.len(),
                &mut reply,
                size_of::<NarwhalSweepMarkerReply>(),
                two_markers.as_mut_ptr(),
                two_markers.len(),
                two_lines.as_mut_ptr(),
                12,
                two_labels.as_mut_ptr(),
                two_labels.len(),
            )
        },
        STATUS_OK
    );
    hit_req.snapshot_revision = reply.revision;
    hit_req.modifiers = 0;
    assert_eq!(
        unsafe {
            narwhal_ui_sweep_marker_hit(
                handle,
                &hit_req,
                size_of::<NarwhalSweepMarkerHitRequest>(),
                &mut hit_reply,
                size_of::<NarwhalSweepMarkerHitReply>(),
            )
        },
        STATUS_OK
    );
    assert_eq!(hit_reply.kind, HIT_KIND_OVERLAP);

    assert_eq!(narwhal_ui_sweep_marker_destroy(handle), STATUS_OK);
    assert_eq!(narwhal_ui_sweep_marker_destroy(handle), STATUS_ERR_STALE);
}

#[test]
fn c_abi_rejects_bad_pointers_alignment_overlap_utf8_nonfinite_and_bounds() {
    let mut handle: u64 = 0;
    assert_eq!(
        unsafe { narwhal_ui_sweep_marker_create(std::ptr::null_mut()) },
        STATUS_ERR_ARG
    );
    // Unaligned u64 pointer
    let mut buf = [0_u8; 16];
    let unaligned = unsafe { buf.as_mut_ptr().add(1) as *mut u64 };
    assert_eq!(
        unsafe { narwhal_ui_sweep_marker_create(unaligned) },
        STATUS_ERR_ARG
    );

    assert_eq!(
        unsafe { narwhal_ui_sweep_marker_create(&mut handle) },
        STATUS_OK
    );

    let req = NarwhalSweepMarkerRequest {
        scale: 1.0,
        pane_id: 1,
        command_id: 1,
        guides_revision: 1,
        view_revision: 1,
    };
    let mut reply = NarwhalSweepMarkerReply::default();

    // Wrong struct size
    assert_eq!(
        unsafe {
            narwhal_ui_sweep_marker_snapshot(
                handle,
                &req,
                size_of::<NarwhalSweepMarkerRequest>() - 1,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                &mut reply,
                size_of::<NarwhalSweepMarkerReply>(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
            )
        },
        STATUS_ERR_ARG
    );

    // Non-finite scale & zero scale
    for bad_scale in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let bad_req = NarwhalSweepMarkerRequest {
            scale: bad_scale,
            ..req
        };
        assert_eq!(
            unsafe {
                narwhal_ui_sweep_marker_snapshot(
                    handle,
                    &bad_req,
                    size_of::<NarwhalSweepMarkerRequest>(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    &mut reply,
                    size_of::<NarwhalSweepMarkerReply>(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                )
            },
            STATUS_ERR_ARG
        );
    }

    // Malformed UTF-8 label
    let bad_utf8 = [0xFF_u8, 0xFE_u8];
    let guide_bad_utf8 = [NarwhalSweepMarkerGuideInput {
        anchor_x: 10.0,
        anchor_y: 20.0,
        tip_x: 30.0,
        tip_y: 20.0,
        label_off: 0,
        label_len: 2,
        flags: GUIDE_FLAG_ANCHOR_VALID | GUIDE_FLAG_TIP_VALID,
        reserved: 0,
    }];
    assert_eq!(
        unsafe {
            narwhal_ui_sweep_marker_snapshot(
                handle,
                &req,
                size_of::<NarwhalSweepMarkerRequest>(),
                guide_bad_utf8.as_ptr(),
                1,
                bad_utf8.as_ptr(),
                bad_utf8.len(),
                &mut reply,
                size_of::<NarwhalSweepMarkerReply>(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
            )
        },
        STATUS_ERR_ARG
    );

    // Non-finite anchor when anchor_valid
    let guide_nan = [NarwhalSweepMarkerGuideInput {
        anchor_x: f64::NAN,
        anchor_y: 20.0,
        tip_x: 30.0,
        tip_y: 20.0,
        label_off: 0,
        label_len: 0,
        flags: GUIDE_FLAG_ANCHOR_VALID | GUIDE_FLAG_TIP_VALID,
        reserved: 0,
    }];
    assert_eq!(
        unsafe {
            narwhal_ui_sweep_marker_snapshot(
                handle,
                &req,
                size_of::<NarwhalSweepMarkerRequest>(),
                guide_nan.as_ptr(),
                1,
                std::ptr::null(),
                0,
                &mut reply,
                size_of::<NarwhalSweepMarkerReply>(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
            )
        },
        STATUS_ERR_ARG
    );

    // Overlapping input & output labels buffer
    let mut shared_label = *b"ok";
    let guide_ok = [NarwhalSweepMarkerGuideInput {
        anchor_x: 10.0,
        anchor_y: 20.0,
        tip_x: 30.0,
        tip_y: 20.0,
        label_off: 0,
        label_len: 2,
        flags: GUIDE_FLAG_ANCHOR_VALID | GUIDE_FLAG_TIP_VALID,
        reserved: 0,
    }];
    let mut item_buf = [NarwhalSweepMarkerDrawItem::default(); 1];
    let mut line_buf = [0.0_f64; 12];
    assert_eq!(
        unsafe {
            narwhal_ui_sweep_marker_snapshot(
                handle,
                &req,
                size_of::<NarwhalSweepMarkerRequest>(),
                guide_ok.as_ptr(),
                1,
                shared_label.as_ptr(),
                shared_label.len(),
                &mut reply,
                size_of::<NarwhalSweepMarkerReply>(),
                item_buf.as_mut_ptr(),
                1,
                line_buf.as_mut_ptr(),
                6,
                shared_label.as_mut_ptr(),
                shared_label.len(),
            )
        },
        STATUS_ERR_ARG
    );

    // Capacity bound exceeded
    assert_eq!(
        unsafe {
            narwhal_ui_sweep_marker_snapshot(
                handle,
                &req,
                size_of::<NarwhalSweepMarkerRequest>(),
                std::ptr::null(),
                usize::MAX,
                std::ptr::null(),
                0,
                &mut reply,
                size_of::<NarwhalSweepMarkerReply>(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
            )
        },
        STATUS_ERR_BOUND
    );

    // Hit with non-finite pointer & overlapping request/reply
    let mut overlap_hit_buf = [0_u64; 16];
    let bad_hit_req = NarwhalSweepMarkerHitRequest {
        snapshot_revision: 1,
        pane_id: 1,
        command_id: 1,
        guides_revision: 1,
        view_revision: 1,
        pointer_x: f64::INFINITY,
        pointer_y: 0.0,
        modifiers: 0,
        reserved: 0,
    };
    let mut hit_reply = NarwhalSweepMarkerHitReply::default();
    assert_eq!(
        unsafe {
            narwhal_ui_sweep_marker_hit(
                handle,
                &bad_hit_req,
                size_of::<NarwhalSweepMarkerHitRequest>(),
                &mut hit_reply,
                size_of::<NarwhalSweepMarkerHitReply>(),
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(
        unsafe {
            narwhal_ui_sweep_marker_hit(
                handle,
                overlap_hit_buf.as_ptr() as *const NarwhalSweepMarkerHitRequest,
                size_of::<NarwhalSweepMarkerHitRequest>(),
                overlap_hit_buf.as_mut_ptr() as *mut NarwhalSweepMarkerHitReply,
                size_of::<NarwhalSweepMarkerHitReply>(),
            )
        },
        STATUS_ERR_ARG
    );

    assert_eq!(narwhal_ui_sweep_marker_destroy(handle), STATUS_OK);
}
