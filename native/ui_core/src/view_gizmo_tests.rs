//! Focused axis-orientation-gizmo projection, hit, quaternion, draw-list and ABI tests (#1307).
use crate::draw_list::{validate, HEADER_BYTES, OP_RECT, OP_TEXT_RAW, OP_TRIS, RECORD_BYTES};
use crate::theme::{self, ThemeId};
use crate::view_gizmo::{
    box_for_region, draw_list, ease_transition, enabled, hit, layout, orbit_drag, pointer_inside,
    quat_look_from, release_is_click, set_enabled, slerp_step, target_quat, transition_quat,
    AxisGizmoColors, AxisGizmoOptions, Endpoint, GizmoAxis, Quat, Rect, AXIS_COUNT,
    GIZMO_BACKDROP_RADIUS, GIZMO_DISC_SEGMENTS, GIZMO_MAX_ORBIT_SENSITIVITY,
    GIZMO_MAX_ORBIT_STEP_RAD, GIZMO_NEGATIVE_RADIUS, GIZMO_POSITIVE_RADIUS, GIZMO_RING_RADIUS,
    GIZMO_SIZE, GIZMO_TRANSITION_MS, NO_AXIS,
};
use crate::view_gizmo_ffi::{
    narwhal_ui_view_gizmo_abi, narwhal_ui_view_gizmo_draw, narwhal_ui_view_gizmo_enabled,
    narwhal_ui_view_gizmo_hit, narwhal_ui_view_gizmo_layout, narwhal_ui_view_gizmo_set_enabled,
    NarwhalViewGizmoColors, NarwhalViewGizmoDrawInput, ViewGizmoEndpointOut, ViewGizmoHitOut,
};
use std::collections::BTreeMap;
use std::mem::MaybeUninit;
use std::sync::Mutex;

/// Tests that touch the View-options switch hold this lock so parallel tests
/// never observe another test's toggle.
static SWITCH_LOCK: Mutex<()> = Mutex::new(());

const ENABLED: AxisGizmoOptions = AxisGizmoOptions { enabled: true };
const IDENTITY: Quat = [1.0, 0.0, 0.0, 0.0];
#[allow(clippy::approx_constant)]
const VIEW_FRONT: Quat = [0.7071, 0.7071, 0.0, 0.0];
const VIEW_RIGHT: Quat = [0.5, 0.5, 0.5, 0.5];
const PERSPECTIVE: Quat = [0.836518, 0.482962, 0.129406, 0.224139];

fn quat_close(a: Quat, b: Quat, tol: f64) -> bool {
    let pos = (0..4).all(|i| (a[i] - b[i]).abs() <= tol);
    let neg = (0..4).all(|i| (a[i] + b[i]).abs() <= tol);
    pos || neg
}

fn quat_rotate(q: Quat, v: [f64; 3]) -> [f64; 3] {
    let mul = |a: Quat, b: Quat| {
        [
            a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
            a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
            a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
            a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
        ]
    };
    let p = [0.0, v[0], v[1], v[2]];
    let r = mul(mul(q, p), [q[0], -q[1], -q[2], -q[3]]);
    [r[1], r[2], r[3]]
}

fn normalize(q: Quat) -> Quat {
    let n = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    q.map(|v| v / n)
}

fn normalize3(v: [f64; 3]) -> [f64; 3] {
    let n = v.iter().map(|x| x * x).sum::<f64>().sqrt();
    v.map(|x| x / n)
}

fn find(endpoints: &[Endpoint; AXIS_COUNT], axis: GizmoAxis) -> Endpoint {
    *endpoints
        .iter()
        .find(|endpoint| endpoint.axis == axis)
        .unwrap()
}

fn all_directions() -> Vec<[f64; 3]> {
    let mut out = Vec::new();
    for x in -1..=1 {
        for y in -1..=1 {
            for z in -1..=1 {
                if (x, y, z) != (0, 0, 0) {
                    out.push([x as f64, y as f64, z as f64]);
                }
            }
        }
    }
    out
}

fn op_counts(bytes: &[u8]) -> BTreeMap<u32, usize> {
    let summary = validate(bytes).expect("a published list validates");
    let mut out = BTreeMap::new();
    for i in 0..summary.records {
        let at = HEADER_BYTES + i * RECORD_BYTES;
        let op = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        *out.entry(op).or_insert(0) += 1;
    }
    out
}

#[derive(Clone, Debug)]
struct TrisRecord {
    vertices: Vec<[f32; 2]>,
    color: [f32; 4],
}

type TextRecord = (f32, f32, Vec<u8>);
type ParsedRecords = (Vec<TrisRecord>, Vec<TextRecord>, Vec<u32>);

fn records(bytes: &[u8]) -> ParsedRecords {
    let summary = validate(bytes).unwrap();
    let arena = HEADER_BYTES + summary.records * RECORD_BYTES;
    let mut tris = Vec::new();
    let mut texts = Vec::new();
    let mut ops = Vec::new();
    for i in 0..summary.records {
        let at = HEADER_BYTES + i * RECORD_BYTES;
        let op = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let offset = u32::from_le_bytes(bytes[at + 8..at + 12].try_into().unwrap()) as usize;
        let count = u32::from_le_bytes(bytes[at + 12..at + 16].try_into().unwrap()) as usize;
        let mut f = [0.0f32; 8];
        for (j, slot) in f.iter_mut().enumerate() {
            *slot = f32::from_le_bytes(bytes[at + 16 + j * 4..at + 20 + j * 4].try_into().unwrap());
        }
        ops.push(op);
        if op == OP_TRIS {
            let mut vertices = Vec::with_capacity(count);
            for k in 0..count {
                let base = arena + offset + k * 8;
                let x = f32::from_le_bytes(bytes[base..base + 4].try_into().unwrap());
                let y = f32::from_le_bytes(bytes[base + 4..base + 8].try_into().unwrap());
                vertices.push([x, y]);
            }
            tris.push(TrisRecord {
                vertices,
                color: [f[4], f[5], f[6], f[7]],
            });
        } else if op == OP_TEXT_RAW {
            let text = bytes[arena + offset..arena + offset + count].to_vec();
            texts.push((f[0], f[1], text));
        }
    }
    (tris, texts, ops)
}

fn ffi_colors(colors: AxisGizmoColors) -> NarwhalViewGizmoColors {
    NarwhalViewGizmoColors {
        axis_x: colors.axis_x,
        axis_y: colors.axis_y,
        axis_z: colors.axis_z,
        backdrop: colors.backdrop,
        text: colors.text,
        hover: colors.hover,
    }
}

#[test]
fn identity_camera_projects_pos_x_right_pos_y_up_pos_z_toward_viewer() {
    let rect = Rect::square(10.0, 20.0, GIZMO_SIZE);
    let endpoints = layout(IDENTITY, rect, &ENABLED).unwrap();
    let center = rect.center();
    let x = find(&endpoints, GizmoAxis::PosX);
    let y = find(&endpoints, GizmoAxis::PosY);
    let z = find(&endpoints, GizmoAxis::PosZ);
    assert!((x.center[0] - (center[0] + GIZMO_RING_RADIUS)).abs() < 1e-9);
    assert!((x.center[1] - center[1]).abs() < 1e-9);
    assert!((y.center[0] - center[0]).abs() < 1e-9);
    assert!((y.center[1] - (center[1] - GIZMO_RING_RADIUS)).abs() < 1e-9);
    assert!((z.center[0] - center[0]).abs() < 1e-9);
    assert!((z.center[1] - center[1]).abs() < 1e-9);
    assert!(z.depth > 0.99, "pos Z must face the viewer: {}", z.depth);
    let neg_z = find(&endpoints, GizmoAxis::NegZ);
    assert!(neg_z.depth < -0.99);
    assert!(x.radius > find(&endpoints, GizmoAxis::NegX).radius);
    assert!((x.radius - GIZMO_POSITIVE_RADIUS).abs() < 1e-9);
    assert!((find(&endpoints, GizmoAxis::NegX).radius - GIZMO_NEGATIVE_RADIUS).abs() < 1e-9);
    assert!((x.depth).abs() < 1e-9);
    assert!((y.depth).abs() < 1e-9);
}

#[test]
fn identity_camera_projection_orders_endpoints_by_depth() {
    let endpoints = layout(IDENTITY, Rect::square(0.0, 0.0, GIZMO_SIZE), &ENABLED).unwrap();
    for pair in endpoints.windows(2) {
        assert!(
            pair[0].depth <= pair[1].depth,
            "layout must be back-to-front: {:?} then {:?}",
            pair[0],
            pair[1]
        );
    }
    assert_eq!(endpoints[0].axis, GizmoAxis::NegZ);
    assert_eq!(endpoints[AXIS_COUNT - 1].axis, GizmoAxis::PosZ);
}

#[test]
fn all_six_endpoints_hit_test_correctly() {
    // A generic orientation keeps all six +/- endpoints distinct on screen.
    let tilt: Quat = normalize([0.84, 0.25, 0.35, 0.22]);
    let rect = Rect::square(5.0, 7.0, GIZMO_SIZE);
    let endpoints = layout(tilt, rect, &ENABLED).unwrap();
    for axis in GizmoAxis::ALL {
        let endpoint = find(&endpoints, axis);
        assert_eq!(hit(&endpoints, endpoint.center), Some(axis), "{axis:?}");
        // Just outside the disc misses this endpoint.
        let outside = [
            endpoint.center[0] + endpoint.radius + 0.1,
            endpoint.center[1],
        ];
        assert!(!endpoints.iter().any(|other| {
            let dx = outside[0] - other.center[0];
            let dy = outside[1] - other.center[1];
            dx * dx + dy * dy <= other.radius * other.radius
        }));
        assert_eq!(hit(&endpoints, outside), None);
    }
    assert_eq!(hit(&endpoints, [f64::NAN, 0.0]), None);
    assert!(hit(&endpoints, [10_000.0, 10_000.0]).is_none());
}

#[test]
fn overlapping_endpoints_resolve_by_depth() {
    let base = Endpoint {
        axis: GizmoAxis::PosX,
        center: [10.0, 10.0],
        radius: 10.0,
        depth: 0.0,
    };
    let mut front_first = [
        Endpoint {
            axis: GizmoAxis::PosX,
            depth: 0.8,
            ..base
        },
        Endpoint {
            axis: GizmoAxis::NegX,
            depth: -0.4,
            center: [11.0, 10.0],
            ..base
        },
        Endpoint {
            axis: GizmoAxis::PosY,
            center: [200.0, 200.0],
            ..base
        },
        Endpoint {
            axis: GizmoAxis::NegY,
            center: [200.0, 200.0],
            ..base
        },
        Endpoint {
            axis: GizmoAxis::PosZ,
            center: [200.0, 200.0],
            ..base
        },
        Endpoint {
            axis: GizmoAxis::NegZ,
            center: [200.0, 200.0],
            ..base
        },
    ];
    assert_eq!(hit(&front_first, [10.5, 10.0]), Some(GizmoAxis::PosX));
    // Reordering the slice must not change depth resolution.
    front_first.swap(0, 1);
    assert_eq!(hit(&front_first, [10.5, 10.0]), Some(GizmoAxis::PosX));
    // At identity +/-Z overlap in the centre; the nearer +Z endpoint wins.
    let endpoints = layout(IDENTITY, Rect::square(0.0, 0.0, GIZMO_SIZE), &ENABLED).unwrap();
    let center = [GIZMO_SIZE * 0.5, GIZMO_SIZE * 0.5];
    assert_eq!(hit(&endpoints, center), Some(GizmoAxis::PosZ));
}

#[test]
fn axis_views_match_tested_quaternions() {
    assert!(quat_close(
        quat_look_from([0.0, 0.0, 1.0]).unwrap(),
        IDENTITY,
        1e-9
    ));
    assert!(quat_close(
        quat_look_from([0.0, -1.0, 0.0]).unwrap(),
        VIEW_FRONT,
        1e-4
    ));
    assert!(quat_close(
        quat_look_from([1.0, 0.0, 0.0]).unwrap(),
        VIEW_RIGHT,
        1e-9
    ));
    for direction in all_directions() {
        let q = quat_look_from(direction).unwrap();
        let norm = q.iter().map(|v| v * v).sum::<f64>().sqrt();
        assert!((norm - 1.0).abs() < 1e-12);
        let unit_dir = normalize3(direction);
        let camera_dir = quat_rotate(q, [0.0, 0.0, 1.0]);
        for axis in 0..3 {
            assert!((camera_dir[axis] - unit_dir[axis]).abs() < 1e-9);
        }
        let forward = quat_rotate(q, [0.0, 0.0, -1.0]);
        for axis in 0..3 {
            assert!((forward[axis] + unit_dir[axis]).abs() < 1e-9);
        }
    }
    assert!(quat_look_from([0.0, 0.0, 0.0]).is_none());
}

#[test]
fn target_quat_returns_six_axis_views_and_flips_aligned_axis() {
    let expected = [
        (GizmoAxis::PosX, VIEW_RIGHT),
        (GizmoAxis::NegX, quat_look_from([-1.0, 0.0, 0.0]).unwrap()),
        (GizmoAxis::PosY, quat_look_from([0.0, 1.0, 0.0]).unwrap()),
        (GizmoAxis::NegY, quat_look_from([0.0, -1.0, 0.0]).unwrap()),
        (GizmoAxis::PosZ, IDENTITY),
        (GizmoAxis::NegZ, quat_look_from([0.0, 0.0, -1.0]).unwrap()),
    ];
    for (axis, want) in expected {
        let got = target_quat(axis, PERSPECTIVE).unwrap();
        assert!(quat_close(got, want, 1e-9), "{axis:?}: {got:?}");
        let norm = got.iter().map(|v| v * v).sum::<f64>().sqrt();
        assert!((norm - 1.0).abs() < 1e-12);
        let camera_dir = normalize3(quat_rotate(got, [0.0, 0.0, 1.0]));
        let want_dir = normalize3(axis.vector());
        for i in 0..3 {
            assert!((camera_dir[i] - want_dir[i]).abs() < 1e-9);
        }
    }
    // Clicking the endpoint of the axis currently being viewed flips to its opposite.
    for axis in GizmoAxis::ALL {
        let current = quat_look_from(axis.vector()).unwrap();
        let flipped = target_quat(axis, current).unwrap();
        let opposite = quat_look_from(axis.opposite().vector()).unwrap();
        assert!(quat_close(flipped, opposite, 1e-9), "{axis:?} should flip");
    }
    // Identity is Top (+Z): clicking +Z goes to Bottom.
    assert!(quat_close(
        target_quat(GizmoAxis::PosZ, IDENTITY).unwrap(),
        quat_look_from([0.0, 0.0, -1.0]).unwrap(),
        1e-9
    ));
    assert!(target_quat(GizmoAxis::PosZ, [0.0; 4]).is_none());
}

#[test]
fn slerp_endpoints_shortest_path_and_transition() {
    let from = IDENTITY;
    let angle = 45.0_f64.to_radians();
    let to = [angle.cos(), angle.sin(), 0.0, 0.0];
    assert!(quat_close(slerp_step(from, to, 0.0).unwrap(), from, 1e-12));
    assert!(quat_close(slerp_step(from, to, 1.0).unwrap(), to, 1e-12));
    // Clamped outside 0..1.
    assert!(quat_close(slerp_step(from, to, -3.0).unwrap(), from, 1e-12));
    assert!(quat_close(slerp_step(from, to, 9.0).unwrap(), to, 1e-12));
    let mid = slerp_step(from, to, 0.5).unwrap();
    let half = 22.5_f64.to_radians();
    assert!(quat_close(mid, [half.cos(), half.sin(), 0.0, 0.0], 1e-12));

    // Opposite hemisphere representation must take the short arc.
    let spin = 60.0_f64.to_radians();
    let target = [spin.cos(), 0.0, 0.0, spin.sin()];
    let shortest = slerp_step(IDENTITY, target.map(|v| -v), 0.5).unwrap();
    let quarter = 30.0_f64.to_radians();
    assert!(
        quat_close(shortest, [quarter.cos(), 0.0, 0.0, quarter.sin()], 1e-12),
        "shortest path midpoint: {shortest:?}"
    );
    // The same rotation (q vs -q) has zero angular motion.
    assert!(quat_close(
        slerp_step(IDENTITY, [-1.0, 0.0, 0.0, 0.0], 0.5).unwrap(),
        IDENTITY,
        1e-9
    ));

    // 200 ms eased transition; instant when animations are disabled.
    assert_eq!(GIZMO_TRANSITION_MS, 200.0);
    assert!((ease_transition(0.5) - 0.5).abs() < 1e-12);
    assert!(quat_close(
        transition_quat(from, to, 0.0, true).unwrap(),
        from,
        1e-12
    ));
    assert!(quat_close(
        transition_quat(from, to, 200.0, true).unwrap(),
        to,
        1e-12
    ));
    assert!(quat_close(
        transition_quat(from, to, 100.0, true).unwrap(),
        slerp_step(from, to, 0.5).unwrap(),
        1e-12
    ));
    assert!(quat_close(
        transition_quat(from, to, 0.0, false).unwrap(),
        to,
        1e-12
    ));
    assert!(transition_quat(from, to, f64::NAN, true).is_none());
    assert!(slerp_step(from, to, f64::NAN).is_none());
    assert!(slerp_step([0.0; 4], to, 0.5).is_none());
}

#[test]
fn orbit_drag_direction_clamping_and_unit_quat() {
    let dx = 10.0;
    let sensitivity = 0.01;
    let yawed = orbit_drag(IDENTITY, dx, 0.0, sensitivity).unwrap();
    // Top view: positive horizontal drag yaws clockwise around +Z, so camera +X
    // tilts toward -Y; the opposite drag tilts toward +Y.
    let right_axis = quat_rotate(yawed, [1.0, 0.0, 0.0]);
    assert!(right_axis[1] < -1e-6, "{right_axis:?}");
    let reverse = orbit_drag(IDENTITY, -dx, 0.0, sensitivity).unwrap();
    let reverse_axis = quat_rotate(reverse, [1.0, 0.0, 0.0]);
    assert!(reverse_axis[1] > 1e-6, "{reverse_axis:?}");

    let pitched = orbit_drag(IDENTITY, 0.0, dx, sensitivity).unwrap();
    // Positive vertical drag pitches around local +X: camera +Y tilts toward +Z.
    let up_axis = quat_rotate(pitched, [0.0, 1.0, 0.0]);
    assert!(up_axis[2] > 1e-6, "{up_axis:?}");

    // Clamping: huge sensitivity is capped, and one step's yaw/pitch is capped.
    let huge = orbit_drag(IDENTITY, 1.0e12, 1.0e12, 1.0e12).unwrap();
    let max_delta = GIZMO_MAX_ORBIT_STEP_RAD / GIZMO_MAX_ORBIT_SENSITIVITY;
    let capped = orbit_drag(IDENTITY, max_delta, max_delta, GIZMO_MAX_ORBIT_SENSITIVITY).unwrap();
    assert!(quat_close(huge, capped, 1e-9));
    assert!((GIZMO_MAX_ORBIT_SENSITIVITY - 0.05).abs() < 1e-12);
    assert!((GIZMO_MAX_ORBIT_STEP_RAD - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
    let norm = huge.iter().map(|v| v * v).sum::<f64>().sqrt();
    assert!((norm - 1.0).abs() < 1e-12, "unit quaternion");

    // Zero drag normalizes the input orientation; invalid arguments fail closed.
    let zero = orbit_drag([2.0, 0.0, 0.0, 0.0], 0.0, 0.0, sensitivity).unwrap();
    assert!(quat_close(zero, IDENTITY, 1e-12));
    assert!(orbit_drag(IDENTITY, 1.0, 1.0, -0.1).is_none());
    assert!(orbit_drag(IDENTITY, f64::NAN, 1.0, 0.1).is_none());
    assert!(orbit_drag([0.0; 4], 1.0, 1.0, 0.1).is_none());
}

#[test]
fn release_click_slop_and_pointer_inside_footprint() {
    assert_eq!(release_is_click([10.0, 10.0], [10.0, 10.0]), Some(true));
    assert_eq!(release_is_click([10.0, 10.0], [12.0, 13.0]), Some(true));
    assert_eq!(release_is_click([10.0, 10.0], [14.1, 10.0]), Some(false));
    assert_eq!(release_is_click([f64::NAN, 0.0], [0.0, 0.0]), None);
    let rect = Rect::square(100.0, 50.0, GIZMO_SIZE);
    let center = rect.center();
    assert!(pointer_inside(rect, &ENABLED, center));
    assert!(pointer_inside(
        rect,
        &ENABLED,
        [center[0] + GIZMO_BACKDROP_RADIUS - 0.01, center[1]]
    ));
    assert!(!pointer_inside(
        rect,
        &ENABLED,
        [center[0] + GIZMO_BACKDROP_RADIUS + 0.01, center[1]]
    ));
    assert!(!pointer_inside(rect, &AxisGizmoOptions::default(), center));
}

#[test]
fn draw_list_uses_theme_tokens_original_discs_and_depth_order() {
    let light = AxisGizmoColors::for_theme(ThemeId::Light);
    for (got, token) in [
        (light.axis_x, "AXIS_X"),
        (light.axis_y, "AXIS_Y"),
        (light.axis_z, "AXIS_Z"),
    ] {
        let rgb = theme::token_rgb(ThemeId::Light, token).unwrap();
        assert_eq!(
            got,
            [
                rgb[0] as f64 / 255.0,
                rgb[1] as f64 / 255.0,
                rgb[2] as f64 / 255.0,
                1.0
            ]
        );
    }
    assert!(theme::token_rgb(ThemeId::Dark, "AXIS_Z").is_some());
    let dark = AxisGizmoColors::for_theme(ThemeId::Dark);
    assert_ne!(light.axis_z, dark.axis_z);

    let bytes = draw_list(
        IDENTITY,
        [0.0, 0.0, GIZMO_SIZE],
        [800, 600],
        None,
        true,
        light,
        1,
        11.0,
        true,
    )
    .unwrap();
    let summary = validate(&bytes).unwrap();
    assert_eq!((summary.width, summary.height), (800, 600));
    let counts = op_counts(&bytes);
    assert_eq!(counts.get(&OP_RECT).copied().unwrap_or(0), 0);
    // One backdrop + positive spokes + six discs. At Top view +Z projects to
    // the centre, so its zero-length spoke is naturally omitted.
    assert_eq!(counts.get(&OP_TRIS).copied().unwrap_or(0), 9);
    assert_eq!(counts.get(&OP_TEXT_RAW).copied().unwrap_or(0), 3);
    let (tris, texts, _) = records(&bytes);
    assert_eq!(tris[0].vertices.len(), GIZMO_DISC_SEGMENTS * 3);
    assert_eq!(
        tris.iter()
            .filter(|record| record.vertices.len() == 6)
            .count(),
        2,
        "X and Y spokes; the +Z spoke is zero length at Top view"
    );
    let discs: Vec<&TrisRecord> = tris
        .iter()
        .filter(|record| record.vertices.len() == GIZMO_DISC_SEGMENTS * 3)
        .collect();
    assert_eq!(discs.len(), 7, "backdrop + six endpoint discs");
    // Discs are emitted back to front: dim far -Z first, full-strength near +Z last.
    assert_eq!(discs[1].color[2], discs[6].color[2]);
    assert!(discs[1].color[3] < discs[6].color[3]);
    assert!(discs[6].color[3] > 0.99);

    let labels: Vec<&[u8]> = texts.iter().map(|(_, _, t)| t.as_slice()).collect();
    assert!(labels.contains(&b"X".as_slice()));
    assert!(labels.contains(&b"Y".as_slice()));
    assert!(labels.contains(&b"Z".as_slice()));
    assert!(!labels.contains(&b"-X".as_slice()));

    // Hovering a negative endpoint adds its highlight ring and signed label.
    let hovered = draw_list(
        IDENTITY,
        [0.0, 0.0, GIZMO_SIZE],
        [800, 600],
        Some(GizmoAxis::NegX),
        true,
        light,
        1,
        11.0,
        true,
    )
    .unwrap();
    assert_eq!(op_counts(&hovered).get(&OP_TRIS).copied().unwrap_or(0), 10);
    assert_eq!(
        op_counts(&hovered).get(&OP_TEXT_RAW).copied().unwrap_or(0),
        4
    );
    let (_, hovered_texts, _) = records(&hovered);
    assert!(hovered_texts.iter().any(|(_, _, t)| t == b"-X"));

    // Without pointer-inside there is no backdrop; output is deterministic.
    let plain = draw_list(
        IDENTITY,
        [0.0, 0.0, GIZMO_SIZE],
        [800, 600],
        None,
        false,
        light,
        1,
        11.0,
        true,
    )
    .unwrap();
    assert_eq!(op_counts(&plain).get(&OP_TRIS).copied().unwrap_or(0), 8);
    let perspective = draw_list(
        PERSPECTIVE,
        [0.0, 0.0, GIZMO_SIZE],
        [800, 600],
        None,
        false,
        light,
        1,
        11.0,
        true,
    )
    .unwrap();
    let (perspective_tris, _, _) = records(&perspective);
    assert_eq!(
        perspective_tris
            .iter()
            .filter(|record| record.vertices.len() == 6)
            .count(),
        3,
        "all three positive spokes render away from Top view"
    );
    let again = draw_list(
        IDENTITY,
        [0.0, 0.0, GIZMO_SIZE],
        [800, 600],
        None,
        false,
        light,
        1,
        11.0,
        true,
    )
    .unwrap();
    assert_eq!(plain, again);
}

#[test]
fn draw_list_stays_inside_box_and_scales_with_dpi() {
    let corner = [1400.0, 220.0, 1420.0, 240.0];
    let box1 = box_for_region(1600.0, corner, 1.0).unwrap();
    assert_eq!(
        box1,
        [
            1600.0 - 6.0 - GIZMO_SIZE,
            220.0 - 6.0 - GIZMO_SIZE,
            GIZMO_SIZE
        ]
    );
    let box2 = box_for_region(1600.0, corner, 2.0).unwrap();
    assert_eq!(
        box2,
        [
            1600.0 - 12.0 - 2.0 * GIZMO_SIZE,
            220.0 - 12.0 - 2.0 * GIZMO_SIZE,
            2.0 * GIZMO_SIZE
        ]
    );
    assert!(box_for_region(40.0, corner, 1.0).is_none());
    assert!(box_for_region(f64::NAN, corner, 1.0).is_none());

    let colors = AxisGizmoColors::default();
    let mut cameras = vec![IDENTITY, VIEW_FRONT, VIEW_RIGHT, PERSPECTIVE];
    for direction in all_directions() {
        cameras.push(quat_look_from(direction).unwrap());
    }
    for q in cameras {
        for scale in [1.0, 1.5, 2.0] {
            let rect = Rect::square(12.0, 34.0, GIZMO_SIZE * scale);
            let layout_enabled = layout(q, rect, &ENABLED).unwrap();
            for axis in GizmoAxis::ALL {
                let ep = find(&layout_enabled, axis);
                assert!(ep.center[0] - ep.radius >= rect.x - 1e-9);
                assert!(ep.center[0] + ep.radius <= rect.x + rect.width + 1e-9);
                assert!(ep.center[1] - ep.radius >= rect.y - 1e-9);
                assert!(ep.center[1] + ep.radius <= rect.y + rect.height + 1e-9);
            }
            let bytes = draw_list(
                q,
                [12.0, 34.0, GIZMO_SIZE * scale],
                [1920, 1080],
                Some(GizmoAxis::NegZ),
                true,
                colors,
                1,
                11.0 * scale,
                true,
            )
            .unwrap();
            validate(&bytes).unwrap();
            let (tris, texts, _) = records(&bytes);
            let (x0, y0, size) = (12.0_f32, 34.0_f32, (GIZMO_SIZE * scale) as f32);
            for tri in &tris {
                for p in &tri.vertices {
                    assert!(p[0] >= x0 - 0.01 && p[0] <= x0 + size + 0.01, "{p:?}");
                    assert!(p[1] >= y0 - 0.01 && p[1] <= y0 + size + 0.01, "{p:?}");
                }
            }
            for (x, y, _) in &texts {
                assert!(*x >= x0 && *x <= x0 + size, "label x {x}");
                assert!(*y >= y0 && *y <= y0 + size, "label y {y}");
            }
        }
    }

    // Layout radius and spacing scale linearly with the DPI box.
    let one = layout(IDENTITY, Rect::square(0.0, 0.0, GIZMO_SIZE), &ENABLED).unwrap();
    let two = layout(IDENTITY, Rect::square(0.0, 0.0, GIZMO_SIZE * 2.0), &ENABLED).unwrap();
    for axis in GizmoAxis::ALL {
        let a = find(&one, axis);
        let b = find(&two, axis);
        assert!((b.radius - a.radius * 2.0).abs() < 1e-9);
        assert!(((b.center[0] - GIZMO_SIZE) - 2.0 * (a.center[0] - GIZMO_SIZE * 0.5)).abs() < 1e-9);
        assert!(((b.center[1] - GIZMO_SIZE) - 2.0 * (a.center[1] - GIZMO_SIZE * 0.5)).abs() < 1e-9);
    }
}

#[test]
fn view_options_switch_gates_draw_hit_and_layout_ffi() {
    let _guard = SWITCH_LOCK.lock().unwrap();
    let previous = u32::from(set_enabled(false));
    assert_eq!(narwhal_ui_view_gizmo_abi(), 1);
    assert_eq!(std::mem::size_of::<ViewGizmoEndpointOut>(), 40);
    assert_eq!(std::mem::size_of::<ViewGizmoHitOut>(), 80);
    assert_eq!(std::mem::size_of::<NarwhalViewGizmoColors>(), 192);
    assert_eq!(std::mem::size_of::<NarwhalViewGizmoDrawInput>(), 280);
    assert!(!AxisGizmoOptions::default().enabled);
    assert!(!enabled());
    assert_eq!(narwhal_ui_view_gizmo_enabled(), 0);
    assert_eq!(narwhal_ui_view_gizmo_set_enabled(1), 0);
    assert_eq!(narwhal_ui_view_gizmo_enabled(), 1);
    assert!(enabled());
    assert_eq!(narwhal_ui_view_gizmo_set_enabled(0), 1);
    assert!(!enabled());
    assert_eq!(narwhal_ui_view_gizmo_set_enabled(1), 0);
    assert!(enabled());

    let q = PERSPECTIVE;
    let b = [12.0, 34.0, GIZMO_SIZE];
    let mut endpoints = [ViewGizmoEndpointOut::default(); AXIS_COUNT];
    let mut count = 0usize;
    let rc = unsafe {
        narwhal_ui_view_gizmo_layout(
            q.as_ptr(),
            b.as_ptr(),
            endpoints.as_mut_ptr(),
            AXIS_COUNT,
            &mut count,
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(count, AXIS_COUNT);
    for pair in endpoints.windows(2) {
        assert!(pair[0].depth <= pair[1].depth);
    }
    assert!(endpoints.iter().all(|e| e.axis < AXIS_COUNT as u32));

    let mut short = [ViewGizmoEndpointOut {
        axis: 99,
        ..Default::default()
    }; AXIS_COUNT - 1];
    let mut count = 0usize;
    let rc = unsafe {
        narwhal_ui_view_gizmo_layout(
            q.as_ptr(),
            b.as_ptr(),
            short.as_mut_ptr(),
            short.len(),
            &mut count,
        )
    };
    assert_eq!(rc, 3);
    assert_eq!(count, AXIS_COUNT);
    assert!(short.iter().all(|e| e.axis == 99));
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_layout(
                std::ptr::null(),
                b.as_ptr(),
                endpoints.as_mut_ptr(),
                AXIS_COUNT,
                &mut count,
            )
        },
        1
    );
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_layout(
                q.as_ptr(),
                b.as_ptr(),
                std::ptr::null_mut(),
                AXIS_COUNT,
                &mut count,
            )
        },
        1
    );
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_layout(
                q.as_ptr(),
                b.as_ptr(),
                endpoints.as_mut_ptr(),
                AXIS_COUNT,
                std::ptr::null_mut(),
            )
        },
        1
    );

    let top = IDENTITY;
    let box_ = [0.0, 0.0, GIZMO_SIZE];
    let top_eps = layout(top, Rect::square(0.0, 0.0, GIZMO_SIZE), &ENABLED).unwrap();
    let pos_x = find(&top_eps, GizmoAxis::PosX);
    let mut out = MaybeUninit::<ViewGizmoHitOut>::uninit();
    let rc = unsafe {
        narwhal_ui_view_gizmo_hit(
            top.as_ptr(),
            box_.as_ptr(),
            pos_x.center[0],
            pos_x.center[1],
            out.as_mut_ptr(),
            std::mem::size_of::<ViewGizmoHitOut>(),
        )
    };
    assert_eq!(rc, 0);
    let out = unsafe { out.assume_init() };
    assert_eq!(out.axis, GizmoAxis::PosX.code());
    assert_eq!(out.inside, 1);
    assert!(quat_close(out.quat, VIEW_RIGHT, 1e-9));
    assert!((out.radius - GIZMO_POSITIVE_RADIUS).abs() < 1e-9);

    // +Z at Top view flips to Bottom, and +/-Z overlap resolves to the near +Z.
    let center = [GIZMO_SIZE * 0.5, GIZMO_SIZE * 0.5];
    let mut out = MaybeUninit::<ViewGizmoHitOut>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_hit(
                top.as_ptr(),
                box_.as_ptr(),
                center[0],
                center[1],
                out.as_mut_ptr(),
                std::mem::size_of::<ViewGizmoHitOut>(),
            )
        },
        0
    );
    let out = unsafe { out.assume_init() };
    assert_eq!(out.axis, GizmoAxis::PosZ.code());
    assert!(quat_close(
        out.quat,
        quat_look_from([0.0, 0.0, -1.0]).unwrap(),
        1e-9
    ));

    // Miss inside the circular backdrop reports inside=1 with the explicit NO_AXIS marker.
    let mut out = MaybeUninit::<ViewGizmoHitOut>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_hit(
                top.as_ptr(),
                box_.as_ptr(),
                center[0] + GIZMO_BACKDROP_RADIUS - 0.5,
                center[1],
                out.as_mut_ptr(),
                std::mem::size_of::<ViewGizmoHitOut>(),
            )
        },
        0
    );
    let out = unsafe { out.assume_init() };
    assert_eq!(out.axis, NO_AXIS);
    assert_eq!(out.inside, 1);

    let mut out = MaybeUninit::<ViewGizmoHitOut>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_hit(
                top.as_ptr(),
                box_.as_ptr(),
                500.0,
                500.0,
                out.as_mut_ptr(),
                std::mem::size_of::<ViewGizmoHitOut>(),
            )
        },
        0
    );
    let out = unsafe { out.assume_init() };
    assert_eq!(out.axis, NO_AXIS);
    assert_eq!(out.inside, 0);

    // Bad output size, null output, non-finite pointer are argument errors.
    let mut out = MaybeUninit::<ViewGizmoHitOut>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_hit(
                top.as_ptr(),
                box_.as_ptr(),
                center[0],
                center[1],
                out.as_mut_ptr(),
                8,
            )
        },
        1
    );
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_hit(
                top.as_ptr(),
                box_.as_ptr(),
                center[0],
                center[1],
                std::ptr::null_mut(),
                std::mem::size_of::<ViewGizmoHitOut>(),
            )
        },
        1
    );
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_hit(
                top.as_ptr(),
                box_.as_ptr(),
                f64::NAN,
                center[1],
                out.as_mut_ptr(),
                std::mem::size_of::<ViewGizmoHitOut>(),
            )
        },
        1
    );

    let colors = ffi_colors(AxisGizmoColors::default());
    let mut input = NarwhalViewGizmoDrawInput {
        quat: PERSPECTIVE,
        box_: [10.0, 20.0, GIZMO_SIZE],
        region: [800, 600],
        hover_axis: NO_AXIS,
        pointer_inside: 0,
        font_id: 1,
        reserved: 0,
        font_size: 11.0,
        colors,
    };
    let mut needed = 0usize;
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_draw(
                &input,
                std::mem::size_of_val(&input),
                std::ptr::null_mut(),
                0,
                &mut needed,
            )
        },
        3
    );
    assert!(needed > 32);
    let mut out = vec![0u8; needed];
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_draw(
                &input,
                std::mem::size_of_val(&input),
                out.as_mut_ptr(),
                out.len(),
                &mut needed,
            )
        },
        0
    );
    assert_eq!(op_counts(&out).get(&OP_TEXT_RAW).copied().unwrap_or(0), 3);

    // Pointer-inside + hovered negative endpoint adds backdrop + highlight + label.
    input.pointer_inside = 1;
    input.hover_axis = GizmoAxis::NegY.code();
    let plain = draw_list(
        input.quat,
        input.box_,
        input.region,
        None,
        false,
        AxisGizmoColors::default(),
        1,
        11.0,
        true,
    )
    .unwrap();
    let mut needed = 0usize;
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_draw(
                &input,
                std::mem::size_of_val(&input),
                std::ptr::null_mut(),
                0,
                &mut needed,
            )
        },
        3
    );
    let mut hovered = vec![0u8; needed];
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_draw(
                &input,
                std::mem::size_of_val(&input),
                hovered.as_mut_ptr(),
                hovered.len(),
                &mut needed,
            )
        },
        0
    );
    assert!(
        op_counts(&hovered).get(&OP_TRIS).copied().unwrap_or(0)
            > op_counts(&plain).get(&OP_TRIS).copied().unwrap_or(0) + 1
    );

    // Invalid arguments fail closed without changing status-0 paths.
    input.reserved = 1;
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_draw(
                &input,
                std::mem::size_of_val(&input),
                hovered.as_mut_ptr(),
                hovered.len(),
                &mut needed,
            )
        },
        1
    );
    input.reserved = 0;
    input.pointer_inside = 2;
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_draw(
                &input,
                std::mem::size_of_val(&input),
                hovered.as_mut_ptr(),
                hovered.len(),
                &mut needed,
            )
        },
        1
    );
    input.pointer_inside = 1;
    input.hover_axis = AXIS_COUNT as u32;
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_draw(
                &input,
                std::mem::size_of_val(&input),
                hovered.as_mut_ptr(),
                hovered.len(),
                &mut needed,
            )
        },
        1
    );
    input.hover_axis = NO_AXIS;
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_draw(&input, 8, hovered.as_mut_ptr(), hovered.len(), &mut needed)
        },
        1
    );
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_draw(
                &input,
                std::mem::size_of_val(&input),
                hovered.as_mut_ptr(),
                8,
                &mut needed,
            )
        },
        3
    );

    // Switch off: layout writes zero endpoints, hit misses, draw is a valid empty list.
    assert_eq!(narwhal_ui_view_gizmo_set_enabled(0), 1);
    assert!(!enabled());
    let mut count = 99usize;
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_layout(
                q.as_ptr(),
                b.as_ptr(),
                endpoints.as_mut_ptr(),
                AXIS_COUNT,
                &mut count,
            )
        },
        0
    );
    assert_eq!(count, 0);
    let mut out = MaybeUninit::<ViewGizmoHitOut>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_hit(
                top.as_ptr(),
                box_.as_ptr(),
                pos_x.center[0],
                pos_x.center[1],
                out.as_mut_ptr(),
                std::mem::size_of::<ViewGizmoHitOut>(),
            )
        },
        0
    );
    let out = unsafe { out.assume_init() };
    assert_eq!(out.axis, NO_AXIS);
    assert_eq!(out.inside, 0);
    assert_eq!(out.quat, [0.0; 4]);
    assert_eq!(
        unsafe {
            narwhal_ui_view_gizmo_draw(
                &input,
                std::mem::size_of_val(&input),
                hovered.as_mut_ptr(),
                hovered.len(),
                &mut needed,
            )
        },
        0
    );
    assert_eq!(validate(&hovered[..needed]).unwrap().records, 0);

    // Pure draw_list explicit enabled=false and invalid boxes also fail closed.
    let off = draw_list(
        PERSPECTIVE,
        [0.0, 0.0, GIZMO_SIZE],
        [800, 600],
        None,
        true,
        AxisGizmoColors::default(),
        1,
        11.0,
        false,
    )
    .unwrap();
    assert_eq!(validate(&off).unwrap().records, 0);
    let bad = draw_list(
        PERSPECTIVE,
        [0.0, 0.0, 0.0],
        [800, 600],
        None,
        true,
        AxisGizmoColors::default(),
        1,
        11.0,
        true,
    )
    .unwrap();
    assert_eq!(validate(&bad).unwrap().records, 0);
    assert!(layout(
        IDENTITY,
        Rect::square(0.0, 0.0, GIZMO_SIZE),
        &AxisGizmoOptions::default()
    )
    .is_none());

    assert_eq!(narwhal_ui_view_gizmo_set_enabled(previous), 0);
}
