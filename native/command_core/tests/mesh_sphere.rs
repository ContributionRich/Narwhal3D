//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Acceptance and contract tests for `MeshSphere` (#1223) in `command_core`: Sphere's
//! construction modes, the reference help's Style=UV/Quads/Triangles options, radius 0
//! refused, the counts remembered, and the C ABI effect layout.

use narwhal_command_core::engine::{
    CommandId, EffectKind, Input, Outcome, Payload, Session, StickyStore, Transition,
};
use narwhal_command_core::mesh_sphere::MeshSphereRequest;
use narwhal_command_core::primitives::Supplied;
use narwhal_command_core::protocol::Context;
use narwhal_command_core::{
    nc_session_create, nc_session_destroy, nc_session_effect_points, nc_session_feed,
    nc_session_resolve, EffectResult, InputRecord, PointsRecord, ReplyRecord, SessionConfig,
    ABI_VERSION, INPUT_TEXT, OK, OUTCOME_APPLIED,
};
use narwhal_pure_core::mesh_sphere::{MeshSphere, SphereStyle};
use narwhal_pure_core::primitive_modes::PrimitiveFrame;
use std::mem::size_of;
use std::ptr;

fn run(lines: &[&str]) -> (Session, narwhal_command_core::engine::Reply) {
    let ctx = Context::default();
    let (s, _) = Session::new(CommandId::MeshSphere, 1, &ctx);
    let mut s = s.enable_primitive_modes();
    let mut reply = None;
    for (i, line) in lines.iter().enumerate() {
        let r = s.feed(i as u64 + 1, 1, Input::Text(line), &ctx).unwrap();
        s = r.0;
        reply = Some(r.1);
    }
    (s, reply.unwrap())
}

fn made(lines: &[&str]) -> MeshSphereRequest {
    let (_, r) = run(lines);
    match r.effect.map(|e| e.payload) {
        Some(Payload::CreateMeshSphere(req)) => req,
        other => panic!("{lines:?}: no mesh sphere ({other:?}); {:?}", r.message),
    }
}

fn near(a: [f64; 3], b: [f64; 3]) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
}

/// Closed (every edge used twice, once each way), every vertex on the sphere, outward.
fn check_closed(mesh: &MeshSphere, c: [f64; 3], r: f64) {
    for v in &mesh.vertices {
        let e = [v[0] - c[0], v[1] - c[1], v[2] - c[2]];
        let d = (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt();
        assert!((d - r).abs() < 1e-9, "{v:?} at {d}");
    }
    let mut edges = std::collections::BTreeMap::new();
    for t in mesh.triangles() {
        for k in 0..3 {
            *edges.entry((t[k], t[(k + 1) % 3])).or_insert(0) += 1;
        }
        let [a, b, cc] = t.map(|i| mesh.vertices[i as usize]);
        let (u, w) = (
            [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
            [cc[0] - a[0], cc[1] - a[1], cc[2] - a[2]],
        );
        let n = [
            u[1] * w[2] - u[2] * w[1],
            u[2] * w[0] - u[0] * w[2],
            u[0] * w[1] - u[1] * w[0],
        ];
        let out = (0..3).map(|k| n[k] * (a[k] - c[k])).sum::<f64>();
        assert!(out > 0.0, "inward face {t:?}");
    }
    for (&(a, b), &n) in &edges {
        assert_eq!(n, 1, "edge {a}-{b} used {n} times one way");
        assert_eq!(edges.get(&(b, a)), Some(&1), "open edge {a}-{b}");
    }
}

#[test]
fn mesh_sphere_prompt_flow_emits_the_validated_request() {
    let ctx = Context::default();
    let (s, r0) = Session::new(CommandId::MeshSphere, 7, &ctx);
    assert_eq!(r0.transition, Transition::Prompt);
    assert!(r0.prompt.starts_with("Center of sphere"), "{:?}", r0.prompt);
    for option in ["2Point", "Style=UV", "VerticalFaces=10", "AroundFaces=10"] {
        assert!(r0.prompt.contains(option), "{option}: {:?}", r0.prompt);
    }
    let mut s = s;
    let mut last = r0;
    for (i, line) in ["VerticalFaces=4", "AroundFaces=8", "1,2,3", "2.5"]
        .iter()
        .enumerate()
    {
        (s, last) = s.feed(i as u64 + 1, 7, Input::Text(line), &ctx).unwrap();
    }
    assert_eq!(last.transition, Transition::Effect, "{}", last.message);
    let eff = last.effect.as_ref().unwrap();
    assert_eq!(eff.kind(), EffectKind::CreateMeshSphere);
    let expect = MeshSphereRequest {
        center: [1.0, 2.0, 3.0],
        x: [1.0, 0.0, 0.0],
        y: [0.0, 1.0, 0.0],
        z: [0.0, 0.0, 1.0],
        radius: 2.5,
        vertical_count: 4,
        around_count: 8,
        style: SphereStyle::Uv,
        subdivisions: 0,
    };
    assert_eq!(eff.payload, Payload::CreateMeshSphere(expect.clone()));
    assert_eq!(
        s.effect_points(last.request, eff.id).unwrap(),
        vec![
            [1.0, 2.0, 3.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [2.5, 4.0, 8.0],
            [0.0, 0.0, 0.0],
        ]
    );
    // The request's exact mesh: 2 + 3*8 vertices, 4*8 faces, all on r=2.5.
    let mesh = expect.mesh().unwrap();
    assert_eq!(mesh.vertices.len(), 26);
    assert_eq!(mesh.faces.len(), 32);
    check_closed(&mesh, [1.0, 2.0, 3.0], 2.5);

    let (s, done) = s
        .resolve(
            last.request,
            eff.id,
            Outcome::Applied {
                revision: 8,
                text: "MeshSphere",
            },
        )
        .unwrap();
    assert_eq!(done.transition, Transition::Done);
    assert!(s.finished());
}

/// Reference help: the sphere construction modes.
#[test]
fn the_construction_modes_place_the_sphere() {
    let r = made(&["2Point", "0,0,0", "4,0,0"]);
    assert!(
        near(r.center, [2.0, 0.0, 0.0]) && (r.radius - 2.0).abs() < 1e-9,
        "{r:?}"
    );
    let r = made(&["3Point", "2,0,0", "0,2,0", "-2,0,0"]);
    assert!(
        near(r.center, [0.0; 3]) && (r.radius - 2.0).abs() < 1e-9,
        "{r:?}"
    );
    let r = made(&["0,0,0", "Diameter", "4"]);
    assert!((r.radius - 2.0).abs() < 1e-9, "{r:?}");
    let r = made(&["4Point", "1,0,0", "0,1,0", "-1,0,0", "0,0,1"]);
    assert!(
        near(r.center, [0.0; 3]) && (r.radius - 1.0).abs() < 1e-9,
        "{r:?}"
    );
}

/// Reference help: Tangent, AroundCurve and FitPoints take the host's document answers, as
/// Sphere's do.
#[test]
fn the_host_answered_modes_reach_the_mesh() {
    let ctx = Context::default();
    let (s, _) = Session::new(CommandId::MeshSphere, 1, &ctx);
    let s = s.enable_primitive_modes();
    let (s, _) = s.feed(1, 1, Input::Text("Tangent"), &ctx).unwrap();
    let frame = PrimitiveFrame {
        center: [3.0, 2.0, 0.0],
        radius: 2.0,
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 1.0, 0.0],
        zaxis: [0.0, 0.0, 1.0],
    };
    let (_, r) = s
        .feed_primitive_data(2, 1, Supplied::Tangent(Ok(frame)), &ctx)
        .unwrap();
    match r.effect.map(|e| e.payload) {
        Some(Payload::CreateMeshSphere(m)) => {
            assert!(near(m.center, [3.0, 2.0, 0.0]) && (m.radius - 2.0).abs() < 1e-9)
        }
        other => panic!("{other:?} {}", r.message),
    }
    let (s, _) = Session::new(CommandId::MeshSphere, 1, &ctx);
    let s = s.enable_primitive_modes();
    let (s, r) = s.feed(1, 1, Input::Text("AroundCurve"), &ctx).unwrap();
    assert!(r.prompt.starts_with("Select curve"), "{:?}", r.prompt);
    assert!(s.primitive_wanted().is_none() || r.transition == Transition::Prompt);
    let (s, _) = Session::new(CommandId::MeshSphere, 1, &ctx);
    let (_, r) = s
        .enable_primitive_modes()
        .feed(1, 1, Input::Text("FitPoints"), &ctx)
        .unwrap();
    assert_eq!(r.transition, Transition::Prompt, "{}", r.message);
    assert!(!r.message.contains("not implemented"), "{}", r.message);
}

/// Reference help: Quads starts from a cube (6 faces), Triangles from an icosahedron (20
/// faces), each subdivision splitting every face into four.
#[test]
fn the_styles_build_their_meshes() {
    for (style, sub, faces) in [
        ("Triangles", 0, 20),
        ("Triangles", 1, 80),
        ("Triangles", 2, 320),
        ("Quads", 0, 6),
        ("Quads", 1, 24),
        ("Quads", 3, 384),
    ] {
        let style_line = format!("Style={style}");
        let sub_line = format!("Subdivisions={sub}");
        let r = made(&[&style_line, &sub_line, "1,1,1", "3"]);
        let mesh = r.mesh().unwrap();
        assert_eq!(mesh.faces.len(), faces, "{style} {sub}");
        let quads = mesh
            .faces
            .iter()
            .filter(|f| f.indices_vec().len() == 4)
            .count();
        assert_eq!(quads, if style == "Quads" { faces } else { 0 }, "{style}");
        check_closed(&mesh, [1.0, 1.0, 1.0], 3.0);
    }
}

/// VerticalFaces, AroundFaces, Style and Subdivisions carry to the next run.
#[test]
fn the_style_and_counts_persist_to_the_next_run() {
    let ctx = Context::default();
    let mut store = StickyStore::new();
    let go = |store: &StickyStore, lines: &[&str]| {
        let (s, r) = Session::new(CommandId::MeshSphere, 1, &ctx);
        let (mut s, mut r) = store.seed(s.enable_primitive_modes(), r);
        for (i, line) in lines.iter().enumerate() {
            (s, r) = s.feed(i as u64 + 1, 1, Input::Text(line), &ctx).unwrap();
        }
        let id = r.effect.as_ref().expect("effect").id;
        let Some(Payload::CreateMeshSphere(req)) = r.effect.clone().map(|e| e.payload) else {
            panic!()
        };
        let applied = Outcome::Applied {
            revision: 2,
            text: "MeshSphere1",
        };
        let (s, done) = s.resolve(r.request, id, applied).unwrap();
        (req, StickyStore::completed(&s, &done))
    };
    let (_, update) = go(&store, &["VerticalFaces=4", "AroundFaces=6", "0,0,0", "1"]);
    store.record(update);
    let (r, update) = go(&store, &["0,0,0", "1"]);
    assert_eq!((r.vertical_count, r.around_count), (4, 6));
    store.record(update);
    let (_, update) = go(&store, &["Style=Triangles", "Subdivisions=1", "0,0,0", "1"]);
    store.record(update);
    let (r, _) = go(&store, &["0,0,0", "1"]);
    assert_eq!((r.style, r.subdivisions), (SphereStyle::Triangles, 1));
}

#[test]
fn mesh_sphere_refuses_radius_zero_and_bad_counts_by_name() {
    let (_s, r) = run(&["0,0,0", "0"]);
    assert_eq!(r.transition, Transition::Cancelled);
    assert!(r.effect.is_none());
    for (lines, why) in [
        (&["VerticalFaces=1", "0,0,0", "1"][..], "vertical count"),
        (&["AroundFaces=2", "0,0,0", "1"][..], "around count"),
        (&["VerticalFaces=2.5", "0,0,0", "1"][..], "VerticalFaces"),
        (
            &["Style=Quads", "Subdivisions=7", "0,0,0", "1"][..],
            "subdivisions",
        ),
        (
            &["Style=Triangles", "Subdivisions=6", "0,0,0", "1"][..],
            "subdivisions",
        ),
    ] {
        let (_s, r) = run(lines);
        assert_eq!(r.transition, Transition::Cancelled, "{lines:?}");
        assert!(
            r.message.starts_with("MeshSphere:") && r.message.contains(why),
            "{lines:?} -> {:?}",
            r.message
        );
    }
}

#[test]
fn mesh_sphere_esc_at_any_step_cancels() {
    let ctx = Context::default();
    let (s, _) = Session::new(CommandId::MeshSphere, 1, &ctx);
    let (_s, r) = s.feed(1, 1, Input::Cancel, &ctx).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "MeshSphere cancelled");
}

#[test]
fn mesh_sphere_c_abi_effect_layout() {
    let mut prompt = vec![0u8; 1024];
    let mut message = vec![0u8; 1024];
    let mut reply = ReplyRecord {
        version: ABI_VERSION,
        size: size_of::<ReplyRecord>() as u32,
        request: 0,
        document_revision: 0,
        transition: 0,
        effect_kind: 0,
        flags: 0,
        reserved: 0,
        effect: 0,
        effect_revision: 0,
        point: [0.0; 3],
        prompt: prompt.as_mut_ptr(),
        prompt_capacity: prompt.len(),
        prompt_len: 0,
        message: message.as_mut_ptr(),
        message_capacity: message.len(),
        message_len: 0,
    };
    let cfg = SessionConfig {
        version: ABI_VERSION,
        size: size_of::<SessionConfig>() as u32,
        command: CommandId::MeshSphere as u32,
        reserved: 0,
        document_revision: 3,
        context: ptr::null(),
    };
    let created = unsafe { nc_session_create(&cfg, &mut reply) };
    assert_eq!(created.status, OK);
    assert_eq!(reply.transition, 1);

    let feed_text = |req: u64, text: &str, reply: &mut ReplyRecord| -> i32 {
        let input = InputRecord {
            version: ABI_VERSION,
            size: size_of::<InputRecord>() as u32,
            request: req,
            document_revision: 3,
            kind: INPUT_TEXT,
            reserved: 0,
            point: [0.0; 3],
            text: text.as_ptr(),
            text_len: text.len(),
            context: ptr::null(),
        };
        unsafe { nc_session_feed(created.session, &input, reply) }
    };

    assert_eq!(feed_text(1, "0,0,0", &mut reply), OK);
    assert_eq!(feed_text(2, "VerticalFaces=6", &mut reply), OK);
    assert_eq!(feed_text(3, "5", &mut reply), OK);
    assert_eq!(reply.transition, 2);
    assert_eq!(reply.effect_kind, EffectKind::CreateMeshSphere as u32);
    assert_eq!(reply.point, [0.0, 0.0, 0.0]);

    let mut pts_buf = [[0.0_f64; 3]; 6];
    let mut pts = PointsRecord {
        version: ABI_VERSION,
        size: size_of::<PointsRecord>() as u32,
        request: 3,
        effect: reply.effect,
        count: 0,
        reserved: 0,
        points: pts_buf.as_mut_ptr(),
        points_capacity: pts_buf.len(),
    };
    assert_eq!(
        unsafe { nc_session_effect_points(created.session, &mut pts) },
        OK
    );
    assert_eq!(pts.count, 6);
    assert_eq!(pts_buf[0], [0.0, 0.0, 0.0]);
    assert_eq!(pts_buf[4], [5.0, 6.0, 10.0]);

    let res = EffectResult {
        version: ABI_VERSION,
        size: size_of::<EffectResult>() as u32,
        request: 3,
        effect: reply.effect,
        document_revision: 4,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        text: b"MeshSphere".as_ptr(),
        text_len: 10,
    };
    assert_eq!(
        unsafe { nc_session_resolve(created.session, &res, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, 3);
    assert_eq!(nc_session_destroy(created.session), OK);
}
