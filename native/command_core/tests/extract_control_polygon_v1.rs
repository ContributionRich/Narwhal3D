//! Integration, ABI, packet-wire, and consumer-contract tests for
//! `narwhal_command_core::extract_control_polygon_v1` (#699).
//!
//! All expected vertices, layer selections, prompt transitions, and refusals are
//! derived independently from closed-form curve control geometry and the
//! measured `ExtractControlPolygonCmd` / `bridge.py` specification.

use narwhal_command_core::extract_control_polygon_v1::{
    decode_packet, ecp_v1_encode_packet, ecp_v1_session_claim, ecp_v1_session_create,
    ecp_v1_session_destroy, ecp_v1_session_feed, ecp_v1_session_read_packet,
    ecp_v1_session_resolve, encode_packet_into, ClaimRecordV1, ContextV1, CurveInputRecordV1,
    CurvePolygonOutputV1, CurveSegmentV1, CurveSourceKindV1, EffectOutcomeV1,
    ExtractControlPolygonPacketV1, HomogeneousControlPointV1, InputEventV1, OutcomeRecordV1,
    OutputLayerV1, PacketBuffersV1, PacketHeaderV1, PolylineDescriptorV1, ReplyRecordV1,
    SessionConfigV1, SessionHandleV1, SessionRegistryV1, SessionV1, CANCEL_MESSAGE,
    CONFIG_FLAG_RETAINED_PICK_LOOP, FAMILY_ID_EXTRACT_CONTROL_POLYGON, INPUT_CANCEL, INPUT_ENTER,
    INPUT_TEXT, INPUT_UNDO_PICK, MAX_CONTROL_POINTS_PER_CURVE_V1, MAX_TEXT_BYTES_V1,
    OP_EXTRACT_CURVE_CONTROL_NET, OUTCOME_APPLIED, OUTCOME_CANCELLED, OUTCOME_FAILED,
    PACKET_WIRE_MAGIC_V1, TRANSITION_CANCELLED, TRANSITION_DONE, TRANSITION_EFFECT,
    TRANSITION_FAILED, TRANSITION_PROMPT,
};
use narwhal_command_core::protocol::CPlane;
use narwhal_command_core::{
    ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, LIMIT, MALFORMED, OK, OUT_OF_ORDER,
    REPLY_CLEAR_SELECTION, SESSIONS, STALE, UNSUPPORTED, VERSION_MISMATCH,
};
use std::collections::BTreeMap;
use std::mem::{size_of, MaybeUninit};
use std::ptr;

fn id(tag: u8) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes[0] = tag;
    bytes[15] = tag.wrapping_add(1);
    bytes
}

fn nurbs_record(
    tag: u8,
    name: &str,
    layer: u32,
    degree: u32,
    is_periodic: bool,
    points: Vec<HomogeneousControlPointV1>,
) -> CurveInputRecordV1 {
    CurveInputRecordV1 {
        object_id: id(tag),
        object_revision: 1,
        name: name.into(),
        source_layer: layer,
        source: CurveSourceKindV1::Nurbs {
            degree,
            is_periodic,
            points,
        },
    }
}

fn config(flags: u32, document_revision: u64) -> SessionConfigV1 {
    SessionConfigV1 {
        version: ABI_VERSION,
        size: size_of::<SessionConfigV1>() as u32,
        family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
        op_id: OP_EXTRACT_CURVE_CONTROL_NET,
        flags,
        reserved: 0,
        document_revision,
    }
}

fn read_text(buf: &[u8], len: usize) -> String {
    String::from_utf8(buf[..len].to_vec()).expect("valid utf-8")
}

struct OwnedReply {
    rec: ReplyRecordV1,
    prompt_buf: Vec<u8>,
    msg_buf: Vec<u8>,
}

impl OwnedReply {
    fn new(prompt_cap: usize, msg_cap: usize) -> Self {
        let mut prompt_buf = vec![0u8; prompt_cap];
        let mut msg_buf = vec![0u8; msg_cap];
        let rec = ReplyRecordV1 {
            version: ABI_VERSION,
            size: size_of::<ReplyRecordV1>() as u32,
            request_id: 0,
            document_revision: 0,
            transition: 0,
            family_id: 0,
            op_id: 0,
            flags: 0,
            effect_id: 0,
            effect_revision: 0,
            reserved: 0,
            prompt: if prompt_cap == 0 {
                ptr::null_mut()
            } else {
                prompt_buf.as_mut_ptr()
            },
            prompt_capacity: prompt_cap,
            prompt_len: 0,
            message: if msg_cap == 0 {
                ptr::null_mut()
            } else {
                msg_buf.as_mut_ptr()
            },
            message_capacity: msg_cap,
            message_len: 0,
        };
        Self {
            rec,
            prompt_buf,
            msg_buf,
        }
    }

    fn sync_ptrs(&mut self) {
        self.rec.prompt = if self.prompt_buf.is_empty() {
            ptr::null_mut()
        } else {
            self.prompt_buf.as_mut_ptr()
        };
        self.rec.prompt_capacity = self.prompt_buf.len();
        self.rec.message = if self.msg_buf.is_empty() {
            ptr::null_mut()
        } else {
            self.msg_buf.as_mut_ptr()
        };
        self.rec.message_capacity = self.msg_buf.len();
    }

    fn prompt(&self) -> String {
        read_text(&self.prompt_buf, self.rec.prompt_len)
    }

    fn message(&self) -> String {
        read_text(&self.msg_buf, self.rec.message_len)
    }
}

fn read_packet_via_abi(
    reg: &SessionRegistryV1,
    session: SessionHandleV1,
    request_id: u64,
    effect_id: u64,
) -> (
    PacketHeaderV1,
    Vec<PolylineDescriptorV1>,
    Vec<[f64; 3]>,
    Vec<String>,
) {
    let mut header = PacketHeaderV1 {
        version: 0,
        size: 0,
        family_id: 0,
        op_id: 0,
        reserved: 0,
        output_layer_mode: 0,
        document_revision: 0,
        request_id: 0,
        effect_id: 0,
        current_layer: 0,
        polyline_count: 0,
        total_vertex_count: 0,
        skipped_count: 0,
    };
    let mut probe = PacketBuffersV1 {
        version: ABI_VERSION,
        size: size_of::<PacketBuffersV1>() as u32,
        request_id,
        effect_id,
        reserved: 0,
        header: ptr::null_mut(),
        polylines: ptr::null_mut(),
        polylines_capacity: 0,
        polylines_count: 0,
        vertices: ptr::null_mut(),
        vertices_capacity: 0,
        vertices_count: 0,
        skipped_names: ptr::null_mut(),
        skipped_names_capacity: 0,
        skipped_names_len: 0,
    };
    let status = unsafe { ecp_v1_session_read_packet(reg, session, &mut probe) };
    assert_eq!(status, CAPACITY);

    let mut descs = vec![
        PolylineDescriptorV1 {
            version: 0,
            size: 0,
            source_object_id: [0u8; 16],
            source_object_revision: 0,
            degree: 0,
            output_layer: 0,
            source_layer: 0,
            vertex_offset: 0,
            vertex_count: 0,
            reserved: 0,
        };
        probe.polylines_count
    ];
    let mut verts = vec![[0.0f64; 3]; probe.vertices_count];
    let mut skipped_buf = vec![0u8; probe.skipped_names_len];

    let mut full = PacketBuffersV1 {
        version: ABI_VERSION,
        size: size_of::<PacketBuffersV1>() as u32,
        request_id,
        effect_id,
        reserved: 0,
        header: &mut header,
        polylines: if descs.is_empty() {
            ptr::null_mut()
        } else {
            descs.as_mut_ptr()
        },
        polylines_capacity: descs.len(),
        polylines_count: 0,
        vertices: if verts.is_empty() {
            ptr::null_mut()
        } else {
            verts.as_mut_ptr()
        },
        vertices_capacity: verts.len(),
        vertices_count: 0,
        skipped_names: if skipped_buf.is_empty() {
            ptr::null_mut()
        } else {
            skipped_buf.as_mut_ptr()
        },
        skipped_names_capacity: skipped_buf.len(),
        skipped_names_len: 0,
    };
    let status2 = unsafe { ecp_v1_session_read_packet(reg, session, &mut full) };
    assert_eq!(status2, OK);

    let skipped = if full.skipped_names_len == 0 {
        Vec::new()
    } else {
        let raw = String::from_utf8(skipped_buf[..full.skipped_names_len].to_vec()).unwrap();
        raw.split('\0').map(str::to_owned).collect()
    };
    (header, descs, verts, skipped)
}

#[derive(Clone, Debug, PartialEq)]
struct ConsumerObject {
    id: [u8; 16],
    revision: u64,
    layer: u32,
    degree: u32,
    vertices: Vec<[f64; 3]>,
    raw_bytes: Vec<u8>,
}

/// Independent test-side exact curve consumer with single-record Undo/Redo history.
struct MockSdkDocument {
    revision: u64,
    next_id: u8,
    objects: BTreeMap<[u8; 16], ConsumerObject>,
    undo_stack: Vec<(BTreeMap<[u8; 16], ConsumerObject>, u64)>,
    redo_stack: Vec<(BTreeMap<[u8; 16], ConsumerObject>, u64)>,
}

impl MockSdkDocument {
    fn new(revision: u64) -> Self {
        Self {
            revision,
            next_id: 100,
            objects: BTreeMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    fn insert_source(&mut self, obj: ConsumerObject) {
        self.objects.insert(obj.id, obj);
    }

    fn apply_packet(
        &mut self,
        packet: &ExtractControlPolygonPacketV1,
    ) -> Result<Vec<[u8; 16]>, String> {
        if packet.document_revision != self.revision {
            return Err("stale revision".into());
        }
        // Revalidate every source object before mutating (preflight).
        for poly in &packet.polylines {
            let Some(src) = self.objects.get(&poly.source_object_id) else {
                return Err(format!("missing source object {}", poly.source_name));
            };
            if src.revision != poly.source_object_revision {
                return Err(format!("stale source object {}", poly.source_name));
            }
        }
        let snapshot = (self.objects.clone(), self.revision);
        let mut created_ids = Vec::with_capacity(packet.polylines.len());
        for poly in &packet.polylines {
            let new_id = id(self.next_id);
            self.next_id = self.next_id.wrapping_add(1);
            let mut raw = Vec::new();
            for v in &poly.vertices {
                for c in v {
                    raw.extend_from_slice(&c.to_le_bytes());
                }
            }
            self.objects.insert(
                new_id,
                ConsumerObject {
                    id: new_id,
                    revision: self.revision + 1,
                    layer: poly.output_layer,
                    degree: poly.degree,
                    vertices: poly.vertices.clone(),
                    raw_bytes: raw,
                },
            );
            created_ids.push(new_id);
        }
        self.revision += 1;
        self.undo_stack.push(snapshot);
        self.redo_stack.clear();
        Ok(created_ids)
    }

    fn undo(&mut self) -> bool {
        let Some((prev_objs, prev_rev)) = self.undo_stack.pop() else {
            return false;
        };
        let current = (self.objects.clone(), self.revision);
        self.redo_stack.push(current);
        self.objects = prev_objs;
        self.revision = prev_rev;
        true
    }

    fn redo(&mut self) -> bool {
        let Some((next_objs, next_rev)) = self.redo_stack.pop() else {
            return false;
        };
        let current = (self.objects.clone(), self.revision);
        self.undo_stack.push(current);
        self.objects = next_objs;
        self.revision = next_rev;
        true
    }
}

#[test]
fn quadratic_curve_produces_exact_three_control_vertices_not_evaluated_midpoint() {
    let mut reg = SessionRegistryV1::new();
    let quad = nurbs_record(
        1,
        "quad_crv",
        7,
        2,
        false,
        vec![
            HomogeneousControlPointV1::unweighted([0.0, 0.0, 0.0]),
            HomogeneousControlPointV1::unweighted([1.0, 3.0, 0.0]),
            HomogeneousControlPointV1::unweighted([4.0, 0.0, 0.0]),
        ],
    );
    let ctx = ContextV1 {
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters".into(),
        current_layer: 3,
        selection: Vec::new(),
        objects: vec![quad],
    };

    let mut reply = OwnedReply::new(256, 256);
    let cfg = config(0, 10);
    let created = unsafe { ecp_v1_session_create(&mut reg, &cfg, &ctx, &mut reply.rec) };
    assert_eq!(created.status, OK);
    assert_eq!(reply.rec.transition, TRANSITION_PROMPT);
    assert_eq!(
        reply.prompt(),
        "Select curves or surfaces ( OutputLayer=Current ):"
    );

    // Feed OutputLayer=Input option.
    let opt = b"OutputLayer=Input";
    let status = unsafe {
        ecp_v1_session_feed(
            &mut reg,
            created.session,
            1,
            10,
            INPUT_TEXT,
            0,
            opt.as_ptr(),
            opt.len(),
            &ctx,
            &mut reply.rec,
        )
    };
    assert_eq!(status, OK);
    assert_eq!(reply.rec.transition, TRANSITION_PROMPT);
    assert_eq!(reply.message(), "OutputLayer=Input");
    assert_eq!(
        reply.prompt(),
        "Select curves or surfaces ( OutputLayer=Input ):"
    );

    // Pick quadratic curve by name, then confirm with Enter.
    let pick = b"quad_crv";
    let status = unsafe {
        ecp_v1_session_feed(
            &mut reg,
            created.session,
            2,
            10,
            INPUT_TEXT,
            0,
            pick.as_ptr(),
            pick.len(),
            &ctx,
            &mut reply.rec,
        )
    };
    assert_eq!(status, OK);
    assert_eq!(reply.rec.transition, TRANSITION_PROMPT);
    assert_eq!(
        reply.message(),
        "quad_crv added (1 so far) -- press Enter when done"
    );

    let status = unsafe {
        ecp_v1_session_feed(
            &mut reg,
            created.session,
            3,
            10,
            INPUT_ENTER,
            0,
            ptr::null(),
            0,
            &ctx,
            &mut reply.rec,
        )
    };
    assert_eq!(status, OK);
    assert_eq!(reply.rec.transition, TRANSITION_EFFECT);
    assert_eq!(reply.rec.family_id, FAMILY_ID_EXTRACT_CONTROL_POLYGON);
    assert_eq!(reply.rec.op_id, OP_EXTRACT_CURVE_CONTROL_NET);
    assert_eq!(reply.rec.effect_revision, 10);
    let effect_id = reply.rec.effect_id;
    assert_ne!(effect_id, 0);

    // Claim the packet.
    let mut claim = ClaimRecordV1 {
        version: ABI_VERSION,
        size: size_of::<ClaimRecordV1>() as u32,
        request_id: 3,
        effect_id,
        document_revision: 10,
        family_id: 0,
        op_id: 0,
        output_layer_mode: 0,
        reserved: 0,
        effect_revision: 0,
        polyline_count: 0,
        total_vertex_count: 0,
        skipped_count: 0,
        current_layer: 0,
    };
    assert_eq!(
        unsafe { ecp_v1_session_claim(&mut reg, created.session, &mut claim) },
        OK
    );
    assert_eq!(claim.family_id, FAMILY_ID_EXTRACT_CONTROL_POLYGON);
    assert_eq!(claim.op_id, OP_EXTRACT_CURVE_CONTROL_NET);
    assert_eq!(claim.output_layer_mode, OutputLayerV1::Input as u32);
    assert_eq!(claim.polyline_count, 1);
    assert_eq!(claim.total_vertex_count, 3);
    assert_eq!(claim.skipped_count, 0);
    assert_eq!(claim.current_layer, 3);

    // Read packet via ABI accessor and wire serializer.
    let (hdr, descs, verts, skipped) = read_packet_via_abi(&reg, created.session, 3, effect_id);
    assert_eq!(hdr.version, 1);
    assert_eq!(hdr.size as usize, size_of::<PacketHeaderV1>());
    assert_eq!(hdr.output_layer_mode, OutputLayerV1::Input as u32);
    assert_eq!(descs.len(), 1);
    assert_eq!(descs[0].degree, 1);
    assert_eq!(descs[0].output_layer, 7);
    assert_eq!(descs[0].source_layer, 7);
    assert_eq!(descs[0].vertex_offset, 0);
    assert_eq!(descs[0].vertex_count, 3);
    assert!(skipped.is_empty());

    // Exact ordered literal vertex assertion: midpoint (1.5, 1.5, 0) must NOT appear.
    assert_eq!(
        verts,
        vec![[0.0, 0.0, 0.0], [1.0, 3.0, 0.0], [4.0, 0.0, 0.0]]
    );
    assert!(!verts.contains(&[1.5, 1.5, 0.0]));

    // Wire encode capacity negotiation + decode round-trip.
    let mut wire_len = 0usize;
    assert_eq!(
        unsafe {
            ecp_v1_encode_packet(
                &reg,
                created.session,
                3,
                effect_id,
                ptr::null_mut(),
                0,
                &mut wire_len,
            )
        },
        CAPACITY
    );
    let mut wire_buf = vec![0u8; wire_len];
    let mut written_len = 0usize;
    assert_eq!(
        unsafe {
            ecp_v1_encode_packet(
                &reg,
                created.session,
                3,
                effect_id,
                wire_buf.as_mut_ptr(),
                wire_buf.len(),
                &mut written_len,
            )
        },
        OK
    );
    assert_eq!(written_len, wire_len);
    let decoded = decode_packet(&wire_buf).expect("valid wire packet");
    assert_eq!(decoded.polylines.len(), 1);
    assert_eq!(
        decoded.polylines[0].vertices,
        vec![[0.0, 0.0, 0.0], [1.0, 3.0, 0.0], [4.0, 0.0, 0.0]]
    );
    assert_eq!(decoded.polylines[0].output_layer, 7);

    // Acknowledge APPLIED.
    let summary = b"Created Polyline01";
    let outcome = OutcomeRecordV1 {
        version: ABI_VERSION,
        size: size_of::<OutcomeRecordV1>() as u32,
        request_id: 3,
        effect_id,
        document_revision: 11,
        outcome: OUTCOME_APPLIED,
        created_count: 1,
        reserved: 0,
        text: summary.as_ptr(),
        text_len: summary.len(),
    };
    assert_eq!(
        unsafe { ecp_v1_session_resolve(&mut reg, created.session, &outcome, &mut reply.rec) },
        OK
    );
    assert_eq!(reply.rec.transition, TRANSITION_DONE);
    assert_eq!(reply.rec.document_revision, 11);
    assert_eq!(reply.message(), "Created Polyline01");
    assert_eq!(
        unsafe { ecp_v1_session_destroy(&mut reg, created.session) },
        OK
    );
}

#[test]
fn rational_weights_periodic_wrap_and_polycurve_joints_are_preserved() {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let rational_arc = nurbs_record(
        2,
        "rational_arc",
        2,
        2,
        false,
        vec![
            HomogeneousControlPointV1::unweighted([5.0, 0.0, 0.0]),
            HomogeneousControlPointV1 {
                x: 5.0 * w,
                y: 5.0 * w,
                z: 0.0,
                w,
            },
            HomogeneousControlPointV1::unweighted([0.0, 5.0, 0.0]),
        ],
    );

    let periodic = nurbs_record(
        3,
        "periodic_crv",
        4,
        3,
        true,
        vec![
            HomogeneousControlPointV1::unweighted([0.0, 0.0, 0.0]),
            HomogeneousControlPointV1::unweighted([2.0, 0.0, 0.0]),
            HomogeneousControlPointV1::unweighted([2.0, 2.0, 0.0]),
            HomogeneousControlPointV1::unweighted([0.0, 2.0, 0.0]),
            // 3 trailing wrapped copies matching degree=3:
            HomogeneousControlPointV1::unweighted([0.0, 0.0, 0.0]),
            HomogeneousControlPointV1::unweighted([2.0, 0.0, 0.0]),
            HomogeneousControlPointV1::unweighted([2.0, 2.0, 0.0]),
        ],
    );

    let closed_polycurve = CurveInputRecordV1 {
        object_id: id(4),
        object_revision: 1,
        name: "polycurve_closed".into(),
        source_layer: 5,
        source: CurveSourceKindV1::PolyCurve {
            segments: vec![
                CurveSegmentV1::Line {
                    start: [0.0, 0.0, 0.0],
                    end: [3.0, 0.0, 0.0],
                },
                CurveSegmentV1::Polyline {
                    // Shared joint at (3, 0, 0) within tolerance 1e-9, plus seam back to (0, 0, 0).
                    points: vec![[3.0 + 5e-10, 0.0, 0.0], [3.0, 4.0, 0.0], [0.0, 0.0, 0.0]],
                },
            ],
        },
    };

    // Preselection immediately transitions to EFFECT.
    let ctx = ContextV1 {
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters".into(),
        current_layer: 9,
        selection: vec![
            "rational_arc".into(),
            "periodic_crv".into(),
            "polycurve_closed".into(),
        ],
        objects: vec![rational_arc, periodic, closed_polycurve],
    };

    let (session, reply) = SessionV1::create(&config(0, 1), &ctx).expect("create");
    assert_eq!(reply.transition, TRANSITION_EFFECT);
    let packet = session
        .pending_packet(0, reply.effect_id)
        .expect("pending packet");
    assert_eq!(packet.polylines.len(), 3);
    assert_eq!(packet.current_layer, 9);
    assert_eq!(packet.polylines[0].output_layer, 9);
    assert_eq!(packet.polylines[0].vertices[0], [5.0, 0.0, 0.0]);
    assert!((packet.polylines[0].vertices[1][0] - 5.0).abs() < 1e-12);
    assert!((packet.polylines[0].vertices[1][1] - 5.0).abs() < 1e-12);
    assert_eq!(packet.polylines[0].vertices[2], [0.0, 5.0, 0.0]);

    // Periodic degree-3 with 7 CVs trims 3 trailing wraps -> 4 distinct CVs.
    assert_eq!(
        packet.polylines[1].vertices,
        vec![
            [0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.0, 2.0, 0.0],
            [0.0, 2.0, 0.0],
        ]
    );

    // Closed polycurve deduplicates both the shared interior joint and closing seam.
    assert_eq!(
        packet.polylines[2].vertices,
        vec![[0.0, 0.0, 0.0], [3.0, 0.0, 0.0], [3.0, 4.0, 0.0]]
    );
}

#[test]
fn mock_sdk_consumer_preserves_source_identity_and_undo_redo_semantics() {
    let source_raw: Vec<u8> = [0.0f64, 0.0, 0.0, 1.0, 3.0, 0.0, 4.0, 0.0, 0.0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let mut doc = MockSdkDocument::new(20);
    doc.insert_source(ConsumerObject {
        id: id(11),
        revision: 4,
        layer: 7,
        degree: 2,
        vertices: vec![[0.0, 0.0, 0.0], [1.0, 3.0, 0.0], [4.0, 0.0, 0.0]],
        raw_bytes: source_raw.clone(),
    });

    let ctx = ContextV1 {
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters".into(),
        current_layer: 3,
        selection: Vec::new(),
        objects: vec![CurveInputRecordV1 {
            object_id: id(11),
            object_revision: 4,
            name: "quad_src".into(),
            source_layer: 7,
            source: CurveSourceKindV1::Nurbs {
                degree: 2,
                is_periodic: false,
                points: vec![
                    HomogeneousControlPointV1::unweighted([0.0, 0.0, 0.0]),
                    HomogeneousControlPointV1::unweighted([1.0, 3.0, 0.0]),
                    HomogeneousControlPointV1::unweighted([4.0, 0.0, 0.0]),
                ],
            },
        }],
    };

    let (session, _) = SessionV1::create(&config(0, 20), &ctx).unwrap();
    let (session, _) = session
        .feed(1, 20, InputEventV1::Text("OutputLayer=Input"), &ctx)
        .unwrap();
    let (session, _) = session
        .feed(2, 20, InputEventV1::Text("quad_src"), &ctx)
        .unwrap();
    let (session, reply) = session.feed(3, 20, InputEventV1::Enter, &ctx).unwrap();
    assert_eq!(reply.transition, TRANSITION_EFFECT);

    let packet = session.pending_packet(3, reply.effect_id).unwrap().clone();
    let created_ids = doc.apply_packet(&packet).expect("apply packet");
    assert_eq!(created_ids.len(), 1);
    let created_id = created_ids[0];
    assert_ne!(created_id, id(11));

    // Source object and stable ID are byte-identical after extraction.
    let src_after = doc.objects.get(&id(11)).expect("source retained");
    assert_eq!(src_after.raw_bytes, source_raw);
    assert_eq!(src_after.revision, 4);
    assert_eq!(src_after.layer, 7);

    let result_obj = doc.objects.get(&created_id).expect("created polyline");
    assert_eq!(result_obj.degree, 1);
    assert_eq!(result_obj.layer, 7);
    assert_eq!(
        result_obj.vertices,
        vec![[0.0, 0.0, 0.0], [1.0, 3.0, 0.0], [4.0, 0.0, 0.0]]
    );

    // Resolve APPLIED against the session.
    let (closed, done) = session
        .resolve(
            narwhal_command_core::extract_control_polygon_v1::EffectOutcomeV1::Applied {
                document_revision: doc.revision,
                created_count: 1,
                summary: "Created Polyline",
            },
        )
        .unwrap();
    assert!(closed.is_closed());
    assert_eq!(done.transition, TRANSITION_DONE);

    // Undo removes ONLY the created polygon; Redo restores the exact same result ID and geometry.
    assert!(doc.undo());
    assert_eq!(doc.objects.len(), 1);
    assert!(doc.objects.contains_key(&id(11)));
    assert!(!doc.objects.contains_key(&created_id));

    assert!(doc.redo());
    assert_eq!(doc.objects.len(), 2);
    let redone = doc
        .objects
        .get(&created_id)
        .expect("same result id on redo");
    assert_eq!(
        redone.vertices,
        vec![[0.0, 0.0, 0.0], [1.0, 3.0, 0.0], [4.0, 0.0, 0.0]]
    );
    assert_eq!(redone.layer, 7);
}

#[test]
fn unsupported_surface_polycurve_leaf_and_empty_inputs_refuse_by_name_with_no_effect() {
    let bad_polycurve = CurveInputRecordV1 {
        object_id: id(21),
        object_revision: 1,
        name: "arc_polycurve".into(),
        source_layer: 1,
        source: CurveSourceKindV1::PolyCurve {
            segments: vec![
                CurveSegmentV1::Line {
                    start: [0.0, 0.0, 0.0],
                    end: [1.0, 0.0, 0.0],
                },
                CurveSegmentV1::Unsupported {
                    kind: "ArcCurve".into(),
                },
            ],
        },
    };
    let excluded_surface = CurveInputRecordV1 {
        object_id: id(22),
        object_revision: 1,
        name: "nurbs_srf".into(),
        source_layer: 2,
        source: CurveSourceKindV1::UnsupportedObject {
            kind: "Surface".into(),
        },
    };
    let single_cv = nurbs_record(
        23,
        "degenerate_crv",
        1,
        1,
        false,
        vec![HomogeneousControlPointV1::unweighted([0.0, 0.0, 0.0])],
    );
    let valid_line = CurveInputRecordV1 {
        object_id: id(24),
        object_revision: 1,
        name: "good_line".into(),
        source_layer: 8,
        source: CurveSourceKindV1::Line {
            start: [0.0, 0.0, 0.0],
            end: [5.0, 0.0, 0.0],
        },
    };

    // Case 1: Only unsupported objects -> named refusal, no effect.
    let ctx_bad = ContextV1 {
        selection: vec![
            "arc_polycurve".into(),
            "nurbs_srf".into(),
            "degenerate_crv".into(),
        ],
        objects: vec![
            bad_polycurve.clone(),
            excluded_surface.clone(),
            single_cv.clone(),
        ],
        ..Default::default()
    };
    let (session, reply) = SessionV1::create(&config(0, 1), &ctx_bad).unwrap();
    assert!(session.is_closed());
    assert_eq!(reply.transition, TRANSITION_CANCELLED);
    assert_eq!(reply.effect_id, 0);
    assert!(reply.message.contains("arc_polycurve"));
    assert!(reply.message.contains("nurbs_srf"));
    assert!(reply.message.contains("degenerate_crv"));
    assert!(reply.message.contains("ArcCurve"));

    // Case 2: Mixed valid + unsupported -> emits only valid curve, records skipped names.
    let ctx_mixed = ContextV1 {
        selection: vec!["nurbs_srf".into(), "good_line".into()],
        objects: vec![excluded_surface, valid_line],
        current_layer: 4,
        ..Default::default()
    };
    let (session, reply) = SessionV1::create(&config(0, 5), &ctx_mixed).unwrap();
    assert_eq!(reply.transition, TRANSITION_EFFECT);
    let packet = session.pending_packet(0, reply.effect_id).unwrap();
    assert_eq!(packet.polylines.len(), 1);
    assert_eq!(packet.polylines[0].source_name, "good_line");
    assert_eq!(packet.skipped_names, vec!["nurbs_srf"]);
    let (closed, done) = session
        .resolve(
            narwhal_command_core::extract_control_polygon_v1::EffectOutcomeV1::Applied {
                document_revision: 6,
                created_count: 1,
                summary: "",
            },
        )
        .unwrap();
    assert!(closed.is_closed());
    assert_eq!(done.transition, TRANSITION_DONE);
    assert!(done.message.contains("1 skipped: nurbs_srf"));

    // Case 3: Empty Enter at prompt cancels with exact message.
    let ctx_empty = ContextV1::default();
    let (session, _) = SessionV1::create(&config(0, 1), &ctx_empty).unwrap();
    let (closed, cancel) = session.feed(1, 1, InputEventV1::Enter, &ctx_empty).unwrap();
    assert!(closed.is_closed());
    assert_eq!(cancel.transition, TRANSITION_CANCELLED);
    assert_eq!(cancel.message, CANCEL_MESSAGE);
}

#[test]
fn local_pick_undo_subprompt_and_retained_pick_loop_preserve_boundaries() {
    let line_a = CurveInputRecordV1 {
        object_id: id(31),
        object_revision: 1,
        name: "line_a".into(),
        source_layer: 1,
        source: CurveSourceKindV1::Line {
            start: [0.0, 0.0, 0.0],
            end: [2.0, 0.0, 0.0],
        },
    };
    let line_b = CurveInputRecordV1 {
        object_id: id(32),
        object_revision: 1,
        name: "line_b".into(),
        source_layer: 2,
        source: CurveSourceKindV1::Line {
            start: [0.0, 1.0, 0.0],
            end: [2.0, 1.0, 0.0],
        },
    };
    let ctx = ContextV1 {
        objects: vec![line_a, line_b],
        current_layer: 0,
        ..Default::default()
    };

    let (session, first) =
        SessionV1::create(&config(CONFIG_FLAG_RETAINED_PICK_LOOP, 1), &ctx).unwrap();
    assert_eq!(first.transition, TRANSITION_PROMPT);

    // Bare "OutputLayer" opens value sub-prompt; invalid value stays in sub-prompt; "Input" sets it.
    let (session, sub) = session
        .feed(1, 1, InputEventV1::Text("OutputLayer"), &ctx)
        .unwrap();
    assert_eq!(sub.prompt, "OutputLayer <Current> ( Current  Input ):");
    let (session, bad_val) = session
        .feed(2, 1, InputEventV1::Text("InvalidLayer"), &ctx)
        .unwrap();
    assert_eq!(bad_val.transition, TRANSITION_PROMPT);
    assert!(bad_val
        .message
        .contains("OutputLayer must be one of Current, Input"));
    let (session, set_val) = session
        .feed(3, 1, InputEventV1::Text("Input"), &ctx)
        .unwrap();
    assert_eq!(set_val.message, "OutputLayer=Input");
    assert_eq!(
        set_val.prompt,
        "Select curves or surfaces ( OutputLayer=Input ):"
    );

    // Pick line_a, pick line_b, undo last pick (line_b), confirm -> only line_a is extracted!
    let (session, _) = session
        .feed(4, 1, InputEventV1::Text("line_a"), &ctx)
        .unwrap();
    let (session, _) = session
        .feed(5, 1, InputEventV1::Text("line_b"), &ctx)
        .unwrap();
    let (session, undo_r) = session.feed(6, 1, InputEventV1::UndoPick, &ctx).unwrap();
    assert_eq!(undo_r.transition, TRANSITION_PROMPT);
    assert_eq!(undo_r.document_revision, 1);
    assert_eq!(undo_r.message, "Removed last pick (1 remaining)");

    // Also verify INPUT_UNDO_PICK through the C ABI wrapper.
    let mut abi_reg = SessionRegistryV1::new();
    let mut abi_reply = OwnedReply::new(256, 256);
    let abi_s =
        unsafe { ecp_v1_session_create(&mut abi_reg, &config(0, 1), &ctx, &mut abi_reply.rec) };
    assert_eq!(abi_s.status, OK);
    assert_eq!(
        unsafe {
            ecp_v1_session_feed(
                &mut abi_reg,
                abi_s.session,
                1,
                1,
                INPUT_TEXT,
                0,
                b"line_a".as_ptr(),
                6,
                &ctx,
                &mut abi_reply.rec,
            )
        },
        OK
    );
    assert_eq!(
        unsafe {
            ecp_v1_session_feed(
                &mut abi_reg,
                abi_s.session,
                2,
                1,
                INPUT_UNDO_PICK,
                0,
                ptr::null(),
                0,
                &ctx,
                &mut abi_reply.rec,
            )
        },
        OK
    );
    assert_eq!(abi_reply.message(), "Removed last pick");
    assert_eq!(
        unsafe { ecp_v1_session_destroy(&mut abi_reg, abi_s.session) },
        OK
    );

    let (session, eff) = session.feed(7, 1, InputEventV1::Enter, &ctx).unwrap();
    assert_eq!(eff.transition, TRANSITION_EFFECT);
    let pkt = session.pending_packet(7, eff.effect_id).unwrap();
    assert_eq!(pkt.polylines.len(), 1);
    assert_eq!(pkt.polylines[0].source_name, "line_a");
    assert_eq!(pkt.polylines[0].output_layer, 1);

    // Resolve APPLIED -> retained pick loop keeps session open at prompt for next batch.
    let (session, next_prompt) = session
        .resolve(
            narwhal_command_core::extract_control_polygon_v1::EffectOutcomeV1::Applied {
                document_revision: 2,
                created_count: 1,
                summary: "Created PolylineA",
            },
        )
        .unwrap();
    assert!(!session.is_closed());
    assert_eq!(next_prompt.transition, TRANSITION_PROMPT);
    assert_eq!(
        next_prompt.prompt,
        "Select curves or surfaces ( OutputLayer=Input ):"
    );

    // Second pick in retained loop extracts line_b with distinct effect_id and request watermark preserved.
    let (session, _) = session
        .feed(8, 2, InputEventV1::Text("line_b"), &ctx)
        .unwrap();
    let (session, eff2) = session.feed(9, 2, InputEventV1::Enter, &ctx).unwrap();
    assert_eq!(eff2.transition, TRANSITION_EFFECT);
    assert_ne!(eff2.effect_id, eff.effect_id);
    assert_eq!(
        session.pending_packet(9, eff2.effect_id).unwrap().polylines[0].source_name,
        "line_b"
    );
}

#[test]
fn schema_version_size_reserved_capacity_stale_duplicate_and_wire_controls() {
    let mut reg = SessionRegistryV1::new();
    let line = CurveInputRecordV1 {
        object_id: id(41),
        object_revision: 1,
        name: "l1".into(),
        source_layer: 1,
        source: CurveSourceKindV1::Line {
            start: [0.0, 0.0, 0.0],
            end: [1.0, 2.0, 3.0],
        },
    };
    let ctx = ContextV1 {
        selection: vec!["l1".into()],
        objects: vec![line],
        ..Default::default()
    };

    // 1. Version mismatch, bad size, nonzero reserved, unsupported op, null pointers.
    let mut tiny_reply = OwnedReply::new(4, 4);
    let mut bad_ver = config(0, 1);
    bad_ver.version = 2;
    assert_eq!(
        unsafe { ecp_v1_session_create(&mut reg, &bad_ver, &ctx, &mut tiny_reply.rec) }.status,
        VERSION_MISMATCH
    );
    let mut bad_size = config(0, 1);
    bad_size.size -= 4;
    assert_eq!(
        unsafe { ecp_v1_session_create(&mut reg, &bad_size, &ctx, &mut tiny_reply.rec) }.status,
        MALFORMED
    );
    let mut bad_res = config(0, 1);
    bad_res.reserved = 1;
    assert_eq!(
        unsafe { ecp_v1_session_create(&mut reg, &bad_res, &ctx, &mut tiny_reply.rec) }.status,
        MALFORMED
    );
    let mut bad_op = config(0, 1);
    bad_op.op_id = 99;
    assert_eq!(
        unsafe { ecp_v1_session_create(&mut reg, &bad_op, &ctx, &mut tiny_reply.rec) }.status,
        UNSUPPORTED
    );
    assert_eq!(reg.count(), 0);

    // 2. Non-finite coordinates rejected without creating session.
    let mut nan_ctx = ctx.clone();
    nan_ctx.objects[0].source = CurveSourceKindV1::Line {
        start: [f64::NAN, 0.0, 0.0],
        end: [1.0, 0.0, 0.0],
    };
    let mut full_reply = OwnedReply::new(256, 256);
    assert_eq!(
        unsafe { ecp_v1_session_create(&mut reg, &config(0, 1), &nan_ctx, &mut full_reply.rec) }
            .status,
        MALFORMED
    );
    assert_eq!(reg.count(), 0);

    // 3. Create with empty prompt/message capacity on preselection -> EFFECT has empty prompt/msg so OK,
    // while non-preselected create with undersized prompt buffer returns CAPACITY and creates NO session.
    let empty_ctx = ContextV1::default();
    assert_eq!(
        unsafe { ecp_v1_session_create(&mut reg, &config(0, 1), &empty_ctx, &mut tiny_reply.rec) }
            .status,
        CAPACITY
    );
    assert_eq!(reg.count(), 0);
    assert!(tiny_reply.rec.prompt_len > 4);

    // Retry create with exact reported capacity succeeds.
    tiny_reply.prompt_buf = vec![0u8; tiny_reply.rec.prompt_len];
    tiny_reply.sync_ptrs();
    let s_prompt =
        unsafe { ecp_v1_session_create(&mut reg, &config(0, 1), &empty_ctx, &mut tiny_reply.rec) };
    assert_eq!(s_prompt.status, OK);
    assert_eq!(reg.count(), 1);

    // Request ordering & stale revision on feed (never mutates state on refusal).
    assert_eq!(
        unsafe {
            ecp_v1_session_feed(
                &mut reg,
                s_prompt.session,
                0,
                1,
                INPUT_ENTER,
                0,
                ptr::null(),
                0,
                &empty_ctx,
                &mut full_reply.rec,
            )
        },
        MALFORMED
    );
    assert_eq!(
        unsafe {
            ecp_v1_session_feed(
                &mut reg,
                s_prompt.session,
                2,
                0,
                INPUT_ENTER,
                0,
                ptr::null(),
                0,
                &empty_ctx,
                &mut full_reply.rec,
            )
        },
        STALE
    );
    let pick = b"OutputLayer";
    assert_eq!(
        unsafe {
            ecp_v1_session_feed(
                &mut reg,
                s_prompt.session,
                2,
                1,
                INPUT_TEXT,
                0,
                pick.as_ptr(),
                pick.len(),
                &empty_ctx,
                &mut full_reply.rec,
            )
        },
        OK
    );
    // Duplicate and out-of-order requests are rejected.
    assert_eq!(
        unsafe {
            ecp_v1_session_feed(
                &mut reg,
                s_prompt.session,
                2,
                1,
                INPUT_ENTER,
                0,
                ptr::null(),
                0,
                &empty_ctx,
                &mut full_reply.rec,
            )
        },
        DUPLICATE
    );
    assert_eq!(
        unsafe {
            ecp_v1_session_feed(
                &mut reg,
                s_prompt.session,
                1,
                1,
                INPUT_ENTER,
                0,
                ptr::null(),
                0,
                &empty_ctx,
                &mut full_reply.rec,
            )
        },
        OUT_OF_ORDER
    );

    // 4. Effect pending -> BUSY on feed/Cancel, STALE on wrong revision claim, DUPLICATE on second claim.
    let s_eff =
        unsafe { ecp_v1_session_create(&mut reg, &config(0, 10), &ctx, &mut full_reply.rec) };
    assert_eq!(s_eff.status, OK);
    assert_eq!(full_reply.rec.transition, TRANSITION_EFFECT);
    let eid = full_reply.rec.effect_id;

    assert_eq!(
        unsafe {
            ecp_v1_session_feed(
                &mut reg,
                s_eff.session,
                1,
                10,
                INPUT_CANCEL,
                0,
                ptr::null(),
                0,
                &ctx,
                &mut full_reply.rec,
            )
        },
        BUSY
    );

    let mut bad_claim = ClaimRecordV1 {
        version: ABI_VERSION,
        size: size_of::<ClaimRecordV1>() as u32,
        request_id: 0,
        effect_id: eid,
        document_revision: 9, // stale revision!
        family_id: 0,
        op_id: 0,
        output_layer_mode: 0,
        reserved: 0,
        effect_revision: 0,
        polyline_count: 0,
        total_vertex_count: 0,
        skipped_count: 0,
        current_layer: 0,
    };
    assert_eq!(
        unsafe { ecp_v1_session_claim(&mut reg, s_eff.session, &mut bad_claim) },
        STALE
    );
    bad_claim.document_revision = 10;
    assert_eq!(
        unsafe { ecp_v1_session_claim(&mut reg, s_eff.session, &mut bad_claim) },
        OK
    );
    assert_eq!(
        unsafe { ecp_v1_session_claim(&mut reg, s_eff.session, &mut bad_claim) },
        DUPLICATE
    );

    // Serialization retry on undersized buffer does not advance or consume the effect.
    let mut small_wire = vec![0u8; 8];
    let mut req_len = 0usize;
    assert_eq!(
        unsafe {
            ecp_v1_encode_packet(
                &reg,
                s_eff.session,
                0,
                eid,
                small_wire.as_mut_ptr(),
                small_wire.len(),
                &mut req_len,
            )
        },
        CAPACITY
    );
    assert_eq!(small_wire, vec![0u8; 8]);
    let mut exact_wire = vec![0u8; req_len];
    let mut out_len = 0usize;
    assert_eq!(
        unsafe {
            ecp_v1_encode_packet(
                &reg,
                s_eff.session,
                0,
                eid,
                exact_wire.as_mut_ptr(),
                exact_wire.len(),
                &mut out_len,
            )
        },
        OK
    );

    // Corrupt wire packets must be rejected by decode_packet.
    let mut bad_magic = exact_wire.clone();
    bad_magic[0] = b'X';
    assert_eq!(decode_packet(&bad_magic), Err(MALFORMED));

    let mut bad_wire_ver = exact_wire.clone();
    bad_wire_ver[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(decode_packet(&bad_wire_ver), Err(VERSION_MISMATCH));

    let mut bad_wire_res = exact_wire.clone();
    bad_wire_res[20..24].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(decode_packet(&bad_wire_res), Err(MALFORMED));

    let mut trailing = exact_wire.clone();
    trailing.push(0);
    assert_eq!(decode_packet(&trailing), Err(MALFORMED));

    // Outcome validation: APPLIED without revision advance -> STALE; FAILED with moved revision -> MALFORMED.
    let stale_applied = OutcomeRecordV1 {
        version: ABI_VERSION,
        size: size_of::<OutcomeRecordV1>() as u32,
        request_id: 0,
        effect_id: eid,
        document_revision: 10,
        outcome: OUTCOME_APPLIED,
        created_count: 1,
        reserved: 0,
        text: ptr::null(),
        text_len: 0,
    };
    assert_eq!(
        unsafe {
            ecp_v1_session_resolve(&mut reg, s_eff.session, &stale_applied, &mut full_reply.rec)
        },
        STALE
    );
    let moved_fail = OutcomeRecordV1 {
        version: ABI_VERSION,
        size: size_of::<OutcomeRecordV1>() as u32,
        request_id: 0,
        effect_id: eid,
        document_revision: 11,
        outcome: OUTCOME_FAILED,
        created_count: 0,
        reserved: 0,
        text: ptr::null(),
        text_len: 0,
    };
    assert_eq!(
        unsafe {
            ecp_v1_session_resolve(&mut reg, s_eff.session, &moved_fail, &mut full_reply.rec)
        },
        MALFORMED
    );

    // Proper FAILED outcome at base revision closes with TRANSITION_FAILED, then duplicate resolve returns CLOSED.
    let ok_fail = OutcomeRecordV1 {
        document_revision: 10,
        ..moved_fail
    };
    assert_eq!(
        unsafe { ecp_v1_session_resolve(&mut reg, s_eff.session, &ok_fail, &mut full_reply.rec) },
        OK
    );
    assert_eq!(full_reply.rec.transition, TRANSITION_FAILED);
    assert_eq!(
        unsafe { ecp_v1_session_resolve(&mut reg, s_eff.session, &ok_fail, &mut full_reply.rec) },
        CLOSED
    );

    // Cancelled outcome at base revision on fresh session.
    let s_can =
        unsafe { ecp_v1_session_create(&mut reg, &config(0, 10), &ctx, &mut full_reply.rec) };
    assert_eq!(s_can.status, OK);
    let cancel_out = OutcomeRecordV1 {
        version: ABI_VERSION,
        size: size_of::<OutcomeRecordV1>() as u32,
        request_id: 0,
        effect_id: full_reply.rec.effect_id,
        document_revision: 10,
        outcome: OUTCOME_CANCELLED,
        created_count: 0,
        reserved: 0,
        text: ptr::null(),
        text_len: 0,
    };
    assert_eq!(
        unsafe {
            ecp_v1_session_resolve(&mut reg, s_can.session, &cancel_out, &mut full_reply.rec)
        },
        OK
    );
    assert_eq!(full_reply.rec.transition, TRANSITION_CANCELLED);

    // Destroying a session with a pending effect abandons it cleanly.
    let s_ab =
        unsafe { ecp_v1_session_create(&mut reg, &config(0, 10), &ctx, &mut full_reply.rec) };
    assert_eq!(s_ab.status, OK);
    assert_eq!(
        unsafe { ecp_v1_session_destroy(&mut reg, s_ab.session) },
        OK
    );
    assert_eq!(
        unsafe { ecp_v1_session_destroy(&mut reg, s_ab.session) },
        STALE
    );

    // Check magic constant usage and Rust encode_packet_into capacity failure with a valid packet.
    let valid_pkt = ExtractControlPolygonPacketV1 {
        schema_version: 1,
        family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
        op_id: OP_EXTRACT_CURVE_CONTROL_NET,
        output_layer_mode: OutputLayerV1::Current,
        document_revision: 1,
        request_id: 1,
        effect_id: 1,
        current_layer: 2,
        polylines: vec![CurvePolygonOutputV1 {
            source_object_id: id(99),
            source_object_revision: 1,
            source_name: "two_pt".into(),
            degree: 1,
            vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
            output_layer: 2,
            source_layer: 7,
        }],
        skipped_names: vec![],
    };
    let mut small = [0xAAu8; 4];
    let cap_err = encode_packet_into(&valid_pkt, &mut small).unwrap_err();
    assert_eq!(cap_err.0, CAPACITY);
    assert!(cap_err.1 > 4);
    assert_eq!(small, [0xAAu8; 4]);
    assert_eq!(&exact_wire[..4], &PACKET_WIRE_MAGIC_V1);

    // OutputLayer validation rejects mismatched output_layer.
    let mut bad_layer_pkt = valid_pkt.clone();
    bad_layer_pkt.output_layer_mode = OutputLayerV1::Input;
    assert_eq!(bad_layer_pkt.validate(), Err(MALFORMED));
}

#[test]
fn abi_record_sizes_match_documented_c_layout() {
    assert_eq!(size_of::<SessionConfigV1>(), 32);
    assert_eq!(size_of::<PolylineDescriptorV1>(), 56);
    assert_eq!(size_of::<PacketHeaderV1>(), 64);
    assert_eq!(size_of::<OutcomeRecordV1>(), 64);
    assert_eq!(size_of::<ClaimRecordV1>(), 72);
    assert_eq!(size_of::<ReplyRecordV1>(), 112);
}

#[test]
fn case_insensitive_lookup_unknown_retry_stale_pick_subprompt_undo_and_bounds() {
    let quad = nurbs_record(
        51,
        "quad_crv",
        7,
        2,
        false,
        vec![
            HomogeneousControlPointV1::unweighted([0.0, 0.0, 0.0]),
            HomogeneousControlPointV1::unweighted([1.0, 3.0, 0.0]),
            HomogeneousControlPointV1::unweighted([4.0, 0.0, 0.0]),
        ],
    );
    let ctx = ContextV1 {
        current_layer: 3,
        objects: vec![quad],
        ..Default::default()
    };

    // Case-insensitive pick ("QUAD_CRV") + unknown typo keeps prompt open with OutputLayer=Input preserved.
    let (session, _) = SessionV1::create(&config(CONFIG_FLAG_RETAINED_PICK_LOOP, 1), &ctx).unwrap();
    let (session, _) = session
        .feed(1, 1, InputEventV1::Text("OutputLayer=Input"), &ctx)
        .unwrap();
    let (session, _) = session
        .feed(2, 1, InputEventV1::Text("qaud_typo"), &ctx)
        .unwrap();
    let (session, typo_reply) = session.feed(3, 1, InputEventV1::Enter, &ctx).unwrap();
    assert!(!session.is_closed());
    assert_eq!(typo_reply.transition, TRANSITION_PROMPT);
    assert!(typo_reply.message.contains("qaud_typo"));
    assert_eq!(
        typo_reply.prompt,
        "Select curves or surfaces ( OutputLayer=Input ):"
    );

    // Retry with case-variant "QUAD_CRV" succeeds.
    let (session, _) = session
        .feed(4, 1, InputEventV1::Text("QUAD_CRV"), &ctx)
        .unwrap();
    let (session, eff) = session.feed(5, 1, InputEventV1::Enter, &ctx).unwrap();
    assert_eq!(eff.transition, TRANSITION_EFFECT);
    let pkt = session.pending_packet(5, eff.effect_id).unwrap();
    assert_eq!(pkt.polylines[0].source_name, "quad_crv");
    assert_eq!(pkt.polylines[0].output_layer, 7);

    // Retained pick loop sets REPLY_CLEAR_SELECTION on APPLIED prompt.
    let (session, loop_reply) = session
        .resolve(EffectOutcomeV1::Applied {
            document_revision: 2,
            created_count: 1,
            summary: "",
        })
        .unwrap();
    assert_eq!(loop_reply.transition, TRANSITION_PROMPT);
    assert_eq!(loop_reply.flags, REPLY_CLEAR_SELECTION);

    // Stale same-name replacement between pick and Enter confirmation is refused.
    let (session, _) = session
        .feed(6, 2, InputEventV1::Text("quad_crv"), &ctx)
        .unwrap();
    let mut replaced_ctx = ctx.clone();
    replaced_ctx.objects[0].object_id = id(52);
    let (session, stale_reply) = session
        .feed(7, 3, InputEventV1::Enter, &replaced_ctx)
        .unwrap();
    assert_eq!(stale_reply.transition, TRANSITION_PROMPT);
    assert!(stale_reply.message.contains("changed or was replaced"));
    assert!(!session.is_closed());

    // UndoPick preserves an active OutputLayer sub-prompt when removing a pick.
    let (session, _) = session
        .feed(8, 3, InputEventV1::Text("quad_crv"), &replaced_ctx)
        .unwrap();
    let (session, sub_open) = session
        .feed(9, 3, InputEventV1::Text("OutputLayer"), &replaced_ctx)
        .unwrap();
    assert_eq!(sub_open.prompt, "OutputLayer <Input> ( Current  Input ):");
    let (session, after_undo) = session
        .feed(10, 3, InputEventV1::UndoPick, &replaced_ctx)
        .unwrap();
    assert_eq!(after_undo.prompt, "OutputLayer <Input> ( Current  Input ):");
    let (_, after_set) = session
        .feed(11, 3, InputEventV1::Text("Current"), &replaced_ctx)
        .unwrap();
    assert_eq!(after_set.message, "OutputLayer=Current");

    // Overlapping out_buf and out_len in ecp_v1_encode_packet is rejected with MALFORMED.
    let mut reg = SessionRegistryV1::new();
    let mut r = OwnedReply::new(256, 256);
    let pre_ctx = ContextV1 {
        selection: vec!["quad_crv".into()],
        objects: ctx.objects.clone(),
        ..Default::default()
    };
    let s = unsafe { ecp_v1_session_create(&mut reg, &config(0, 1), &pre_ctx, &mut r.rec) };
    assert_eq!(s.status, OK);
    let eid = r.rec.effect_id;
    let mut aligned_buf = vec![0usize; 64];
    let out_buf_ptr = aligned_buf.as_mut_ptr() as *mut u8;
    let out_len_ptr = aligned_buf.as_mut_ptr();
    assert_eq!(
        unsafe {
            ecp_v1_encode_packet(
                &reg,
                s.session,
                0,
                eid,
                out_buf_ptr,
                aligned_buf.len() * size_of::<usize>(),
                out_len_ptr,
            )
        },
        MALFORMED
    );

    // OUTCOME_FAILED with non-zero created_count is rejected as MALFORMED, and long Error stays <= MAX_TEXT_BYTES_V1.
    let bad_fail = OutcomeRecordV1 {
        version: ABI_VERSION,
        size: size_of::<OutcomeRecordV1>() as u32,
        request_id: 0,
        effect_id: eid,
        document_revision: 1,
        outcome: OUTCOME_FAILED,
        created_count: 1,
        reserved: 0,
        text: ptr::null(),
        text_len: 0,
    };
    assert_eq!(
        unsafe { ecp_v1_session_resolve(&mut reg, s.session, &bad_fail, &mut r.rec) },
        MALFORMED
    );
    let max_reason = "x".repeat(MAX_TEXT_BYTES_V1);
    let mut big_reply = OwnedReply::new(MAX_TEXT_BYTES_V1, MAX_TEXT_BYTES_V1);
    let long_fail = OutcomeRecordV1 {
        created_count: 0,
        text: max_reason.as_ptr(),
        text_len: max_reason.len(),
        ..bad_fail
    };
    assert_eq!(
        unsafe { ecp_v1_session_resolve(&mut reg, s.session, &long_fail, &mut big_reply.rec) },
        OK
    );
    assert!(big_reply.rec.message_len <= MAX_TEXT_BYTES_V1);
    assert_eq!(unsafe { ecp_v1_session_destroy(&mut reg, s.session) }, OK);

    // PolyCurve with MAX_CONTROL_POINTS_PER_CURVE_V1 distinct points + closing seam succeeds; +1 distinct fails.
    let mut pts: Vec<[f64; 3]> = (0..MAX_CONTROL_POINTS_PER_CURVE_V1)
        .map(|i| [i as f64, 0.0, 0.0])
        .collect();
    let max_closed = CurveInputRecordV1 {
        object_id: id(60),
        object_revision: 1,
        name: "max_poly".into(),
        source_layer: 0,
        source: CurveSourceKindV1::PolyCurve {
            segments: vec![
                CurveSegmentV1::Polyline {
                    points: pts.clone(),
                },
                CurveSegmentV1::Line {
                    start: *pts.last().unwrap(),
                    end: [0.0, 0.0, 0.0],
                },
            ],
        },
    };
    let ok_ctx = ContextV1 {
        selection: vec!["max_poly".into()],
        objects: vec![max_closed],
        ..Default::default()
    };
    let (s_max, r_max) = SessionV1::create(&config(0, 1), &ok_ctx).unwrap();
    assert_eq!(r_max.transition, TRANSITION_EFFECT);
    assert_eq!(
        s_max.pending_packet(0, r_max.effect_id).unwrap().polylines[0]
            .vertices
            .len(),
        MAX_CONTROL_POINTS_PER_CURVE_V1
    );

    pts.push([MAX_CONTROL_POINTS_PER_CURVE_V1 as f64, 1.0, 0.0]);
    let over_ctx = ContextV1 {
        selection: vec!["over_poly".into()],
        objects: vec![CurveInputRecordV1 {
            object_id: id(61),
            object_revision: 1,
            name: "over_poly".into(),
            source_layer: 0,
            source: CurveSourceKindV1::PolyCurve {
                segments: vec![
                    CurveSegmentV1::Polyline {
                        points: pts[..MAX_CONTROL_POINTS_PER_CURVE_V1].to_vec(),
                    },
                    CurveSegmentV1::Line {
                        start: pts[MAX_CONTROL_POINTS_PER_CURVE_V1 - 1],
                        end: pts[MAX_CONTROL_POINTS_PER_CURVE_V1],
                    },
                ],
            },
        }],
        ..Default::default()
    };
    let (s_over, r_over) = SessionV1::create(&config(0, 1), &over_ctx).unwrap();
    assert_eq!(r_over.transition, TRANSITION_CANCELLED);
    assert!(s_over.is_closed());
}

#[test]
fn registry_enforces_session_capacity_limit() {
    let mut reg = SessionRegistryV1::new();
    let ctx = ContextV1::default();
    let mut reply = OwnedReply::new(256, 256);
    let mut handles = Vec::new();
    for _ in 0..SESSIONS {
        let res = unsafe { ecp_v1_session_create(&mut reg, &config(0, 1), &ctx, &mut reply.rec) };
        assert_eq!(res.status, OK);
        handles.push(res.session);
    }
    assert_eq!(reg.count() as usize, SESSIONS);
    let overflow = unsafe { ecp_v1_session_create(&mut reg, &config(0, 1), &ctx, &mut reply.rec) };
    assert_eq!(overflow.status, LIMIT);
    for h in handles {
        assert_eq!(unsafe { ecp_v1_session_destroy(&mut reg, h) }, OK);
    }
    assert_eq!(reg.count(), 0);
}

#[test]
fn maybe_uninit_ffi_buffers_alignment_and_self_overlap_guards() {
    let mut reg = SessionRegistryV1::new();
    let quad = nurbs_record(
        70,
        "mu_quad",
        7,
        2,
        false,
        vec![
            HomogeneousControlPointV1::unweighted([0.0, 0.0, 0.0]),
            HomogeneousControlPointV1::unweighted([1.0, 3.0, 0.0]),
            HomogeneousControlPointV1::unweighted([4.0, 0.0, 0.0]),
        ],
    );
    let skipped = CurveInputRecordV1 {
        object_id: id(71),
        object_revision: 1,
        name: "mu_pt".into(),
        source_layer: 0,
        source: CurveSourceKindV1::UnsupportedObject {
            kind: "Point".into(),
        },
    };
    let ctx = ContextV1 {
        current_layer: 3,
        selection: vec!["mu_quad".into(), "mu_pt".into()],
        objects: vec![quad, skipped],
        ..Default::default()
    };

    // Uninitialized ReplyRecordV1 buffers: CAPACITY first, then OK.
    let mut uninit_prompt: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); 4];
    let mut uninit_msg: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); 4];
    let mut reply_rec = ReplyRecordV1 {
        version: ABI_VERSION,
        size: size_of::<ReplyRecordV1>() as u32,
        request_id: 0,
        document_revision: 0,
        transition: 0,
        family_id: 0,
        op_id: 0,
        flags: 0,
        effect_id: 0,
        effect_revision: 0,
        reserved: 0,
        prompt: uninit_prompt.as_mut_ptr().cast::<u8>(),
        prompt_capacity: uninit_prompt.len(),
        prompt_len: 0,
        message: uninit_msg.as_mut_ptr().cast::<u8>(),
        message_capacity: uninit_msg.len(),
        message_len: 0,
    };

    // Empty prompt ctx triggers CAPACITY on uninitialized ReplyRecordV1 buffers.
    let empty_ctx = ContextV1::default();
    let cap_res =
        unsafe { ecp_v1_session_create(&mut reg, &config(0, 1), &empty_ctx, &mut reply_rec) };
    assert_eq!(cap_res.status, CAPACITY);
    assert_eq!(reg.count(), 0);
    uninit_prompt.resize_with(reply_rec.prompt_len, MaybeUninit::uninit);
    uninit_msg.resize_with(reply_rec.message_len.max(1), MaybeUninit::uninit);
    reply_rec.prompt = uninit_prompt.as_mut_ptr().cast::<u8>();
    reply_rec.prompt_capacity = uninit_prompt.len();
    reply_rec.message = uninit_msg.as_mut_ptr().cast::<u8>();
    reply_rec.message_capacity = uninit_msg.len();
    let prompt_res =
        unsafe { ecp_v1_session_create(&mut reg, &config(0, 1), &empty_ctx, &mut reply_rec) };
    assert_eq!(prompt_res.status, OK);
    let init_prompt = unsafe {
        std::slice::from_raw_parts(uninit_prompt.as_ptr().cast::<u8>(), reply_rec.prompt_len)
    };
    assert_eq!(
        std::str::from_utf8(init_prompt).unwrap(),
        "Select curves or surfaces ( OutputLayer=Current ):"
    );
    assert_eq!(
        unsafe { ecp_v1_session_destroy(&mut reg, prompt_res.session) },
        OK
    );

    // Preselected session emitting effect for MaybeUninit packet & encoder tests.
    let created = unsafe { ecp_v1_session_create(&mut reg, &config(0, 5), &ctx, &mut reply_rec) };
    assert_eq!(created.status, OK);
    assert_eq!(reply_rec.transition, TRANSITION_EFFECT);
    let eid = reply_rec.effect_id;

    // 1. ecp_v1_encode_packet with MaybeUninit<usize> + Vec<MaybeUninit<u8>> (CAPACITY -> OK).
    let mut uninit_len = MaybeUninit::<usize>::uninit();
    let mut short_wire: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); 8];
    assert_eq!(
        unsafe {
            ecp_v1_encode_packet(
                &reg,
                created.session,
                0,
                eid,
                short_wire.as_mut_ptr().cast::<u8>(),
                short_wire.len(),
                uninit_len.as_mut_ptr(),
            )
        },
        CAPACITY
    );
    let required_len = unsafe { uninit_len.assume_init() };
    assert!(required_len > 8);

    let mut uninit_len2 = MaybeUninit::<usize>::uninit();
    let mut full_wire: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); required_len];
    assert_eq!(
        unsafe {
            ecp_v1_encode_packet(
                &reg,
                created.session,
                0,
                eid,
                full_wire.as_mut_ptr().cast::<u8>(),
                full_wire.len(),
                uninit_len2.as_mut_ptr(),
            )
        },
        OK
    );
    let written_len = unsafe { uninit_len2.assume_init() };
    assert_eq!(written_len, required_len);
    let wire_slice =
        unsafe { std::slice::from_raw_parts(full_wire.as_ptr().cast::<u8>(), written_len) };
    let decoded = decode_packet(wire_slice).expect("decode MaybeUninit wire");
    assert_eq!(
        decoded.polylines[0].vertices,
        vec![[0.0, 0.0, 0.0], [1.0, 3.0, 0.0], [4.0, 0.0, 0.0]]
    );

    // Unaligned out_len pointer must return MALFORMED without writing.
    let mut unaligned_storage = [0u8; size_of::<usize>() + 4];
    let unaligned_len_ptr = unsafe { unaligned_storage.as_mut_ptr().add(1).cast::<usize>() };
    assert_eq!(
        unsafe {
            ecp_v1_encode_packet(
                &reg,
                created.session,
                0,
                eid,
                ptr::null_mut(),
                0,
                unaligned_len_ptr,
            )
        },
        MALFORMED
    );

    // 2. ecp_v1_session_read_packet with MaybeUninit outputs (CAPACITY -> OK).
    let mut mu_bufs = PacketBuffersV1 {
        version: ABI_VERSION,
        size: size_of::<PacketBuffersV1>() as u32,
        request_id: 0,
        effect_id: eid,
        reserved: 0,
        header: ptr::null_mut(),
        polylines: ptr::null_mut(),
        polylines_capacity: 0,
        polylines_count: 0,
        vertices: ptr::null_mut(),
        vertices_capacity: 0,
        vertices_count: 0,
        skipped_names: ptr::null_mut(),
        skipped_names_capacity: 0,
        skipped_names_len: 0,
    };
    assert_eq!(
        unsafe { ecp_v1_session_read_packet(&reg, created.session, &mut mu_bufs) },
        CAPACITY
    );
    assert_eq!(mu_bufs.polylines_count, 1);
    assert_eq!(mu_bufs.vertices_count, 3);
    assert_eq!(mu_bufs.skipped_names_len, 5);

    // Self-overlap: skipped_names overlapping `mu_bufs` itself must return MALFORMED.
    let mu_bufs_ptr = (&mut mu_bufs as *mut PacketBuffersV1).cast::<u8>();
    mu_bufs.skipped_names = mu_bufs_ptr;
    mu_bufs.skipped_names_capacity = 4;
    assert_eq!(
        unsafe { ecp_v1_session_read_packet(&reg, created.session, &mut mu_bufs) },
        MALFORMED
    );

    // Unaligned header pointer must return MALFORMED.
    let mut raw_hdr_storage = [0u8; size_of::<PacketHeaderV1>() + 8];
    let unaligned_hdr = unsafe { raw_hdr_storage.as_mut_ptr().add(1).cast::<PacketHeaderV1>() };
    mu_bufs.skipped_names = ptr::null_mut();
    mu_bufs.skipped_names_capacity = 0;
    mu_bufs.header = unaligned_hdr;
    assert_eq!(
        unsafe { ecp_v1_session_read_packet(&reg, created.session, &mut mu_bufs) },
        MALFORMED
    );

    // Valid MaybeUninit read succeeds.
    let mut mu_hdr = MaybeUninit::<PacketHeaderV1>::uninit();
    let mut mu_descs: Vec<MaybeUninit<PolylineDescriptorV1>> =
        vec![MaybeUninit::uninit(); mu_bufs.polylines_count];
    let mut mu_verts: Vec<MaybeUninit<[f64; 3]>> =
        vec![MaybeUninit::uninit(); mu_bufs.vertices_count];
    let mut mu_skipped: Vec<MaybeUninit<u8>> =
        vec![MaybeUninit::uninit(); mu_bufs.skipped_names_len];
    let mut read_bufs = PacketBuffersV1 {
        version: ABI_VERSION,
        size: size_of::<PacketBuffersV1>() as u32,
        request_id: 0,
        effect_id: eid,
        reserved: 0,
        header: mu_hdr.as_mut_ptr(),
        polylines: mu_descs.as_mut_ptr().cast::<PolylineDescriptorV1>(),
        polylines_capacity: mu_descs.len(),
        polylines_count: 0,
        vertices: mu_verts.as_mut_ptr().cast::<[f64; 3]>(),
        vertices_capacity: mu_verts.len(),
        vertices_count: 0,
        skipped_names: mu_skipped.as_mut_ptr().cast::<u8>(),
        skipped_names_capacity: mu_skipped.len(),
        skipped_names_len: 0,
    };
    assert_eq!(
        unsafe { ecp_v1_session_read_packet(&reg, created.session, &mut read_bufs) },
        OK
    );
    let init_hdr = unsafe { mu_hdr.assume_init() };
    let init_desc = unsafe { mu_descs[0].assume_init() };
    let init_verts = unsafe {
        [
            mu_verts[0].assume_init(),
            mu_verts[1].assume_init(),
            mu_verts[2].assume_init(),
        ]
    };
    let init_skipped = unsafe {
        std::slice::from_raw_parts(
            mu_skipped.as_ptr().cast::<u8>(),
            read_bufs.skipped_names_len,
        )
    };
    assert_eq!(init_hdr.polyline_count, 1);
    assert_eq!(init_desc.vertex_count, 3);
    assert_eq!(
        init_verts,
        [[0.0, 0.0, 0.0], [1.0, 3.0, 0.0], [4.0, 0.0, 0.0]]
    );
    assert_eq!(init_skipped, b"mu_pt");

    assert_eq!(
        unsafe { ecp_v1_session_destroy(&mut reg, created.session) },
        OK
    );
}

#[test]
fn multi_polyline_preflight_rollback_and_solid_mesh_point_display_proxy_refusals() {
    // (a) Multi-polyline consumer preflight failure on second curve leaves document completely unchanged.
    let mut doc = MockSdkDocument::new(30);
    doc.insert_source(ConsumerObject {
        id: id(80),
        revision: 2,
        layer: 1,
        degree: 1,
        vertices: vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
        raw_bytes: vec![1, 2, 3],
    });
    doc.insert_source(ConsumerObject {
        id: id(81),
        revision: 5, // document has revision 5, while packet was built against stale revision 4
        layer: 1,
        degree: 1,
        vertices: vec![[0.0, 1.0, 0.0], [2.0, 1.0, 0.0]],
        raw_bytes: vec![4, 5, 6],
    });
    let initial_snapshot = (doc.objects.clone(), doc.revision, doc.undo_stack.len());

    let ctx_two = ContextV1 {
        selection: vec!["c1".into(), "c2".into()],
        objects: vec![
            CurveInputRecordV1 {
                object_id: id(80),
                object_revision: 2,
                name: "c1".into(),
                source_layer: 1,
                source: CurveSourceKindV1::Line {
                    start: [0.0, 0.0, 0.0],
                    end: [2.0, 0.0, 0.0],
                },
            },
            CurveInputRecordV1 {
                object_id: id(81),
                object_revision: 4, // stale on second curve!
                name: "c2".into(),
                source_layer: 1,
                source: CurveSourceKindV1::Line {
                    start: [0.0, 1.0, 0.0],
                    end: [2.0, 1.0, 0.0],
                },
            },
        ],
        ..Default::default()
    };
    let (session, reply) = SessionV1::create(&config(0, 30), &ctx_two).unwrap();
    assert_eq!(reply.transition, TRANSITION_EFFECT);
    let pkt = session.pending_packet(0, reply.effect_id).unwrap();
    assert_eq!(pkt.polylines.len(), 2);

    let err = doc
        .apply_packet(pkt)
        .expect_err("stale second curve must fail consumer preflight");
    assert!(err.contains("c2"));
    assert_eq!(
        (doc.objects.clone(), doc.revision, doc.undo_stack.len()),
        initial_snapshot
    );

    // Acknowledge failure at base revision 30; also test cancellation on an identical second session.
    let (closed_fail, fail_reply) = session
        .resolve(EffectOutcomeV1::Failed {
            document_revision: 30,
            reason: &err,
        })
        .unwrap();
    assert!(closed_fail.is_closed());
    assert_eq!(fail_reply.transition, TRANSITION_FAILED);
    assert_eq!(fail_reply.document_revision, 30);

    let (session2, reply2) = SessionV1::create(&config(0, 30), &ctx_two).unwrap();
    assert_eq!(reply2.transition, TRANSITION_EFFECT);
    let (closed_cancel, cancel_reply) = session2
        .resolve(EffectOutcomeV1::Cancelled {
            document_revision: 30,
        })
        .unwrap();
    assert!(closed_cancel.is_closed());
    assert_eq!(cancel_reply.transition, TRANSITION_CANCELLED);
    assert_eq!(
        (doc.objects.clone(), doc.revision, doc.undo_stack.len()),
        initial_snapshot
    );

    // (b) Solid/Brep, Mesh, Point, and DisplayProxyOnly inputs are refused by name and kind.
    let excluded = vec![
        CurveInputRecordV1 {
            object_id: id(82),
            object_revision: 1,
            name: "box_solid".into(),
            source_layer: 0,
            source: CurveSourceKindV1::UnsupportedObject {
                kind: "Solid".into(),
            },
        },
        CurveInputRecordV1 {
            object_id: id(83),
            object_revision: 1,
            name: "brep_poly".into(),
            source_layer: 0,
            source: CurveSourceKindV1::UnsupportedObject {
                kind: "Brep".into(),
            },
        },
        CurveInputRecordV1 {
            object_id: id(84),
            object_revision: 1,
            name: "tri_mesh".into(),
            source_layer: 0,
            source: CurveSourceKindV1::UnsupportedObject {
                kind: "Mesh".into(),
            },
        },
        CurveInputRecordV1 {
            object_id: id(85),
            object_revision: 1,
            name: "lone_pt".into(),
            source_layer: 0,
            source: CurveSourceKindV1::UnsupportedObject {
                kind: "Point".into(),
            },
        },
        CurveInputRecordV1 {
            object_id: id(86),
            object_revision: 1,
            name: "proxy_only".into(),
            source_layer: 0,
            source: CurveSourceKindV1::UnsupportedObject {
                kind: "DisplayProxyOnly".into(),
            },
        },
    ];
    for rec in &excluded {
        let one_ctx = ContextV1 {
            selection: vec![rec.name.clone()],
            objects: vec![rec.clone()],
            ..Default::default()
        };
        let (s_one, r_one) = SessionV1::create(&config(0, 1), &one_ctx).unwrap();
        assert!(s_one.is_closed());
        assert_eq!(r_one.transition, TRANSITION_CANCELLED);
        assert_eq!(r_one.effect_id, 0);
        assert!(r_one.message.contains(&rec.name));
        let CurveSourceKindV1::UnsupportedObject { ref kind } = rec.source else {
            panic!("expected UnsupportedObject");
        };
        assert!(r_one.message.contains(kind));
    }

    // Mixed selection: 1 valid curve + all excluded kinds -> emits only the curve, skips all 5 by name.
    let valid_curve = CurveInputRecordV1 {
        object_id: id(87),
        object_revision: 1,
        name: "real_curve".into(),
        source_layer: 2,
        source: CurveSourceKindV1::Line {
            start: [1.0, 2.0, 3.0],
            end: [4.0, 5.0, 6.0],
        },
    };
    let mut mixed_objs = excluded;
    mixed_objs.push(valid_curve);
    let mixed_ctx = ContextV1 {
        selection: vec![
            "box_solid".into(),
            "brep_poly".into(),
            "tri_mesh".into(),
            "lone_pt".into(),
            "proxy_only".into(),
            "real_curve".into(),
        ],
        objects: mixed_objs,
        current_layer: 0,
        ..Default::default()
    };
    let (s_mix, r_mix) = SessionV1::create(&config(0, 10), &mixed_ctx).unwrap();
    assert_eq!(r_mix.transition, TRANSITION_EFFECT);
    let mix_pkt = s_mix.pending_packet(0, r_mix.effect_id).unwrap();
    assert_eq!(mix_pkt.polylines.len(), 1);
    assert_eq!(mix_pkt.polylines[0].source_name, "real_curve");
    assert_eq!(
        mix_pkt.skipped_names,
        vec![
            "box_solid",
            "brep_poly",
            "tri_mesh",
            "lone_pt",
            "proxy_only"
        ]
    );
    let (closed_mix, done_mix) = s_mix
        .resolve(EffectOutcomeV1::Applied {
            document_revision: 11,
            created_count: 1,
            summary: "",
        })
        .unwrap();
    assert!(closed_mix.is_closed());
    assert!(done_mix
        .message
        .contains("5 skipped: box_solid, brep_poly, tri_mesh, lone_pt, proxy_only"));
}
