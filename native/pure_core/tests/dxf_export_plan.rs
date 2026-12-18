//! #679 DXF export layer/unit/diagnostic plan: C ABI soundness, independent
//! literal decoder, MaybeUninit buffer tests, and independent DXF reader round-trip.
use narwhal_pure_core::dxf::{
    narwhal_pure_core_dxf_owned_capacity, narwhal_pure_core_dxf_owned_encode,
    narwhal_pure_core_dxf_reader24_decode, DxfOwnedEntity, DxfOwnedInput, DxfOwnedLayer,
    DxfReader24Diagnostic,
};
use narwhal_pure_core::dxf_export_plan::{
    narwhal_dxf_export_plan_prepare_v1, narwhal_dxf_export_plan_read_v1,
    narwhal_dxf_export_plan_release_v1, DxfExportItemV1, DxfExportPlanPrepareV1,
};
use std::collections::BTreeMap;
use std::mem::{align_of, size_of, MaybeUninit};
use std::ptr::{null, null_mut};

const UUID_LINE: [u8; 16] = [0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
const UUID_APPROX_A: [u8; 16] = [0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
const UUID_SKIPPED: [u8; 16] = [0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3];
const UUID_REFUSED: [u8; 16] = [0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4];

const ITEM_SIZE: u32 = 120;
const PREPARE_SIZE: u32 = 80;
const SENTINEL_TOKEN: u64 = 0xDEAD_BEEF_CAFE_BABEu64;

#[derive(Debug, PartialEq)]
struct DecodedLayer {
    color: u32,
    name: String,
}

#[derive(Debug, PartialEq)]
struct DecodedItemPlan {
    exact: bool,
    uuid: [u8; 16],
    input_index: u32,
    layer_index: u32,
    true_color: u32,
    layer: String,
}

#[derive(Debug, PartialEq)]
struct DecodedDiag {
    diag_kind: u32,
    uuid: [u8; 16],
    entity_count: u64,
    tolerance: f64,
    name: String,
    reason: String,
}

#[derive(Debug, PartialEq)]
struct DecodedPlan {
    token: u64,
    insunits: i64,
    measurement: i64,
    coord_scale: f64,
    tolerance: f64,
    exportable: bool,
    total_entities: u64,
    layers: Vec<DecodedLayer>,
    item_plans: Vec<DecodedItemPlan>,
    diagnostics: Vec<DecodedDiag>,
    unit_lower: String,
    message: String,
}

/// Independent decoder using literal offsets documented in `dxf_export_plan.h`.
fn decode_plan(bytes: &[u8]) -> DecodedPlan {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let i64_at = |at: usize| i64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());

    assert!(bytes.len() >= 80, "header truncated");
    assert_eq!(u32_at(0), 1, "header abi_version");
    assert_eq!(u32_at(4), 80, "header record_size");
    let token = u64_at(8);
    let insunits = i64_at(16);
    let measurement = i64_at(24);
    let coord_scale = f64_at(32);
    let tolerance = f64_at(40);
    let exportable_u32 = u32_at(48);
    assert!(exportable_u32 == 0 || exportable_u32 == 1);
    assert_eq!(u32_at(52), 0, "header reserved");
    let total_entities = u64_at(56);
    let layer_count = u32_at(64) as usize;
    let item_plan_count = u32_at(68) as usize;
    let diag_count = u32_at(72) as usize;
    let summary_count = u32_at(76) as usize;
    assert_eq!(summary_count, 1);

    let mut pos = 80usize;
    let mut layers = Vec::with_capacity(layer_count);
    for _ in 0..layer_count {
        assert_eq!(u32_at(pos), 1);
        let rec_size = u32_at(pos + 4) as usize;
        assert_eq!(u32_at(pos + 8), 1, "REC_LAYER");
        assert_eq!(u32_at(pos + 12), 0);
        let color = u32_at(pos + 16);
        let name_len = u32_at(pos + 20) as usize;
        assert_eq!(rec_size, 24 + name_len);
        let name = std::str::from_utf8(&bytes[pos + 24..pos + 24 + name_len])
            .unwrap()
            .to_string();
        layers.push(DecodedLayer { color, name });
        pos += rec_size;
    }

    let mut item_plans = Vec::with_capacity(item_plan_count);
    for _ in 0..item_plan_count {
        assert_eq!(u32_at(pos), 1);
        let rec_size = u32_at(pos + 4) as usize;
        assert_eq!(u32_at(pos + 8), 2, "REC_ITEM_PLAN");
        let flags = u32_at(pos + 12);
        assert!(flags == 0 || flags == 1);
        let uuid: [u8; 16] = bytes[pos + 16..pos + 32].try_into().unwrap();
        let input_index = u32_at(pos + 32);
        let layer_index = u32_at(pos + 36);
        let true_color = u32_at(pos + 40);
        let layer_len = u32_at(pos + 44) as usize;
        assert_eq!(rec_size, 48 + layer_len);
        let layer = std::str::from_utf8(&bytes[pos + 48..pos + 48 + layer_len])
            .unwrap()
            .to_string();
        item_plans.push(DecodedItemPlan {
            exact: flags == 1,
            uuid,
            input_index,
            layer_index,
            true_color,
            layer,
        });
        pos += rec_size;
    }

    let mut diagnostics = Vec::with_capacity(diag_count);
    for _ in 0..diag_count {
        assert_eq!(u32_at(pos), 1);
        let rec_size = u32_at(pos + 4) as usize;
        assert_eq!(u32_at(pos + 8), 3, "REC_DIAGNOSTIC");
        let diag_kind = u32_at(pos + 12);
        let uuid: [u8; 16] = bytes[pos + 16..pos + 32].try_into().unwrap();
        let entity_count = u64_at(pos + 32);
        let diag_tol = f64_at(pos + 40);
        let name_len = u32_at(pos + 48) as usize;
        let reason_len = u32_at(pos + 52) as usize;
        assert_eq!(rec_size, 56 + name_len + reason_len);
        let name = std::str::from_utf8(&bytes[pos + 56..pos + 56 + name_len])
            .unwrap()
            .to_string();
        let reason =
            std::str::from_utf8(&bytes[pos + 56 + name_len..pos + 56 + name_len + reason_len])
                .unwrap()
                .to_string();
        diagnostics.push(DecodedDiag {
            diag_kind,
            uuid,
            entity_count,
            tolerance: diag_tol,
            name,
            reason,
        });
        pos += rec_size;
    }

    assert_eq!(u32_at(pos), 1);
    let rec_size = u32_at(pos + 4) as usize;
    assert_eq!(u32_at(pos + 8), 4, "REC_SUMMARY");
    assert_eq!(u32_at(pos + 12), exportable_u32);
    let unit_len = u32_at(pos + 16) as usize;
    let msg_len = u32_at(pos + 20) as usize;
    assert_eq!(rec_size, 24 + unit_len + msg_len);
    let unit_lower = std::str::from_utf8(&bytes[pos + 24..pos + 24 + unit_len])
        .unwrap()
        .to_string();
    let message = std::str::from_utf8(&bytes[pos + 24 + unit_len..pos + 24 + unit_len + msg_len])
        .unwrap()
        .to_string();
    pos += rec_size;
    assert_eq!(pos, bytes.len(), "trailing bytes after summary");

    DecodedPlan {
        token,
        insunits,
        measurement,
        coord_scale,
        tolerance,
        exportable: exportable_u32 == 1,
        total_entities,
        layers,
        item_plans,
        diagnostics,
        unit_lower,
        message,
    }
}

#[allow(dead_code)]
#[derive(Debug)]
enum R24Value {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    List(Vec<R24Value>),
    Point([f64; 3]),
    Floats(Vec<f64>),
    Points(Vec<[f64; 3]>),
    Map(BTreeMap<String, R24Value>),
}

/// Independent reader24 decoder (`DXFR24\0\x01`).
fn decode_reader24_payload(payload: &[u8]) -> R24Value {
    assert!(payload.len() >= 8 && &payload[..8] == b"DXFR24\0\x01");
    let mut off = 8usize;
    fn take<'a>(buf: &'a [u8], off: &mut usize, n: usize) -> &'a [u8] {
        let s = &buf[*off..*off + n];
        *off += n;
        s
    }
    fn u64v(buf: &[u8], off: &mut usize) -> u64 {
        u64::from_le_bytes(take(buf, off, 8).try_into().unwrap())
    }
    fn i64v(buf: &[u8], off: &mut usize) -> i64 {
        i64::from_le_bytes(take(buf, off, 8).try_into().unwrap())
    }
    fn f64v(buf: &[u8], off: &mut usize) -> f64 {
        f64::from_le_bytes(take(buf, off, 8).try_into().unwrap())
    }
    fn node(buf: &[u8], off: &mut usize) -> R24Value {
        let tag = take(buf, off, 1)[0];
        match tag {
            0 => R24Value::None,
            1 => R24Value::Bool(false),
            2 => R24Value::Bool(true),
            3 => R24Value::Int(i64v(buf, off)),
            5 => R24Value::Float(f64v(buf, off)),
            6 => {
                let n = u64v(buf, off) as usize;
                R24Value::Text(String::from_utf8_lossy(take(buf, off, n)).into_owned())
            }
            7 => {
                let n = u64v(buf, off) as usize;
                R24Value::List((0..n).map(|_| node(buf, off)).collect())
            }
            8 => R24Value::Point([f64v(buf, off), f64v(buf, off), f64v(buf, off)]),
            9 => {
                let n = u64v(buf, off) as usize;
                R24Value::Floats((0..n).map(|_| f64v(buf, off)).collect())
            }
            10 => {
                let n = u64v(buf, off) as usize;
                R24Value::Points(
                    (0..n)
                        .map(|_| [f64v(buf, off), f64v(buf, off), f64v(buf, off)])
                        .collect(),
                )
            }
            11 => {
                let n = u64v(buf, off) as usize;
                let mut m = BTreeMap::new();
                for _ in 0..n {
                    let R24Value::Text(k) = node(buf, off) else {
                        panic!("expected text key");
                    };
                    let v = node(buf, off);
                    m.insert(k, v);
                }
                R24Value::Map(m)
            }
            other => panic!("unexpected r24 tag {other}"),
        }
    }
    let root = node(payload, &mut off);
    assert_eq!(off, payload.len());
    root
}

fn read_plan_via_maybe_uninit(token: u64) -> DecodedPlan {
    let required = unsafe { narwhal_dxf_export_plan_read_v1(token, null_mut(), 0) };
    assert!(
        required > 80,
        "expected positive plan length, got {required}"
    );
    let need = required as usize;

    // CAPACITY probe with MaybeUninit<u8> and sentinel buffer: output untouched.
    if need > 16 {
        let mut short_uninit: [MaybeUninit<u8>; 16] = [MaybeUninit::uninit(); 16];
        let rc_uninit = unsafe {
            narwhal_dxf_export_plan_read_v1(token, short_uninit.as_mut_ptr().cast::<u8>(), 16)
        };
        assert_eq!(rc_uninit, required);

        let mut short_sentinel = [0xA5u8; 32];
        let rc_sent =
            unsafe { narwhal_dxf_export_plan_read_v1(token, short_sentinel.as_mut_ptr(), 32) };
        assert_eq!(rc_sent, required);
        assert!(short_sentinel.iter().all(|&b| b == 0xA5));
    }

    // OK probe with MaybeUninit<u8> buffer of exact required length.
    let mut uninit_buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); need];
    let got = unsafe {
        narwhal_dxf_export_plan_read_v1(token, uninit_buf.as_mut_ptr().cast::<u8>(), need)
    };
    assert_eq!(got, required);
    let init_bytes: Vec<u8> = uninit_buf
        .into_iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    decode_plan(&init_bytes)
}

fn emit_and_decode_line_dxf(
    unit: &str,
    plan: &DecodedPlan,
    p0: [f64; 3],
    p1: [f64; 3],
) -> R24Value {
    let mut pool = Vec::new();
    let mut lengths = Vec::new();
    for layer in &plan.layers {
        pool.extend_from_slice(layer.name.as_bytes());
        lengths.push(layer.name.len() as i64);
    }
    let layer_records: Vec<DxfOwnedLayer> = (0..plan.layers.len())
        .map(|idx| DxfOwnedLayer {
            name: idx as i64,
            color: i64::from(plan.layers[idx].color),
        })
        .collect();
    let first = &plan.item_plans[0];
    let entity = DxfOwnedEntity {
        kind: 0, // LINE
        name: i64::from(first.layer_index),
        color: i64::from(first.true_color),
        points: 0,
        closed: 0,
        true_color: 1,
        label: i64::from(first.layer_index),
    };
    let s = plan.coord_scale;
    let nums = [
        p0[0] * s,
        p0[1] * s,
        p0[2] * s,
        p1[0] * s,
        p1[1] * s,
        p1[2] * s,
    ];
    let input = DxfOwnedInput {
        version: 2,
        names: pool.as_ptr(),
        names_len: pool.len(),
        lengths: lengths.as_ptr(),
        names_count: lengths.len(),
        layers: layer_records.as_ptr(),
        layer_count: layer_records.len(),
        entities: &entity,
        entity_count: 1,
        nums: nums.as_ptr(),
        nums_len: nums.len(),
        unit: unit.as_ptr(),
        unit_len: unit.len(),
        unit_mode: 1,
    };
    let mut cap = 0usize;
    let mut diag = [0i64; 3];
    assert_eq!(
        unsafe { narwhal_pure_core_dxf_owned_capacity(&input, &mut cap, diag.as_mut_ptr()) },
        0
    );
    let mut dxf_bytes = vec![0u8; cap];
    let (mut written, mut encoding) = (-1i64, -1i64);
    assert_eq!(
        unsafe {
            narwhal_pure_core_dxf_owned_encode(
                &input,
                dxf_bytes.as_mut_ptr(),
                dxf_bytes.len(),
                &mut written,
                &mut encoding,
                diag.as_mut_ptr(),
            )
        },
        0
    );
    assert_eq!(encoding, 0);
    dxf_bytes.truncate(written as usize);

    // Decode with existing independent DXF reader24.
    let mut rdiag = DxfReader24Diagnostic::default();
    let mut rwritten = 0usize;
    let mut probe = [0u8; 8];
    let rc = unsafe {
        narwhal_pure_core_dxf_reader24_decode(
            dxf_bytes.as_ptr(),
            dxf_bytes.len(),
            4300,
            probe.as_mut_ptr(),
            probe.len(),
            &mut rwritten,
            &mut rdiag,
        )
    };
    assert_eq!(rc, 1);
    let mut decoded = vec![0u8; rdiag.required];
    assert_eq!(
        unsafe {
            narwhal_pure_core_dxf_reader24_decode(
                dxf_bytes.as_ptr(),
                dxf_bytes.len(),
                4300,
                decoded.as_mut_ptr(),
                decoded.len(),
                &mut rwritten,
                &mut rdiag,
            )
        },
        0
    );
    decoded.truncate(rwritten);
    decode_reader24_payload(&decoded)
}

fn item_written(
    uuid: [u8; 16],
    exact: bool,
    entity_count: u64,
    name: &[u8],
    layer: &[u8],
    layer_rgb: [u8; 3],
    display_rgb: [f64; 3],
) -> DxfExportItemV1 {
    DxfExportItemV1 {
        abi_version: 1,
        record_size: ITEM_SIZE,
        uuid,
        kind: 1,
        exact: u32::from(exact),
        entity_count,
        name: if name.is_empty() {
            null()
        } else {
            name.as_ptr()
        },
        name_len: name.len() as u64,
        layer: if layer.is_empty() {
            null()
        } else {
            layer.as_ptr()
        },
        layer_len: layer.len() as u64,
        layer_rgb: [layer_rgb[0], layer_rgb[1], layer_rgb[2], 0],
        reserved: 0,
        display_rgb,
        reason: null(),
        reason_len: 0,
    }
}

#[test]
fn millimeters_and_inches_keep_model_coordinates_and_exact_vs_approx_diagnostics() {
    for (unit, want_insunits, want_measurement, unit_lower) in [
        ("Millimeters", 4i64, 1i64, "millimeters"),
        ("Inches", 1i64, 0i64, "inches"),
    ] {
        let items = [
            item_written(
                UUID_LINE,
                true,
                1,
                b"LineExact",
                b"Cut",
                [255, 0, 0],
                [1.0, 0.0, 0.0],
            ),
            item_written(
                UUID_APPROX_A,
                false,
                1,
                b"A",
                b"Engrave",
                [0, 128, 255],
                [0.0, 0.5 / 255.0, 1.5 / 255.0],
            ),
        ];
        let path = b"out.dxf";
        let req = DxfExportPlanPrepareV1 {
            abi_version: 1,
            record_size: PREPARE_SIZE,
            items: items.as_ptr(),
            item_count: items.len() as u64,
            items_byte_len: (items.len() as u64) * u64::from(ITEM_SIZE),
            unit: unit.as_ptr(),
            unit_len: unit.len() as u64,
            unit_mode: 1,
            reserved: [0; 7],
            tolerance: 0.001,
            path: path.as_ptr(),
            path_len: path.len() as u64,
        };
        let mut token = MaybeUninit::<u64>::uninit();
        assert_eq!(
            unsafe { narwhal_dxf_export_plan_prepare_v1(&req, token.as_mut_ptr()) },
            0
        );
        let tok = unsafe { token.assume_init() };
        assert_ne!(tok, 0);

        let plan = read_plan_via_maybe_uninit(tok);
        assert_eq!(plan.token, tok);
        assert_eq!(plan.insunits, want_insunits);
        assert_eq!(plan.measurement, want_measurement);
        assert_eq!(plan.tolerance, 0.001);
        assert!(plan.exportable);
        assert_eq!(plan.total_entities, 2);
        assert_eq!(plan.unit_lower, unit_lower);

        // Layers: first-seen order with 0x1000000 + RRGGBB.
        assert_eq!(
            plan.layers,
            vec![
                DecodedLayer {
                    color: 0x1FF_0000,
                    name: "Cut".into(),
                },
                DecodedLayer {
                    color: 0x100_80FF,
                    name: "Engrave".into(),
                },
            ]
        );
        assert_eq!(plan.item_plans[0].true_color, 0xFF0000);
        // Half-to-even rounding: 0.5 -> 0, 1.5 -> 2.
        assert_eq!(plan.item_plans[1].true_color, 2);

        // Exact LINE has no approximation note/tolerance; supplied A named with tolerance.
        assert_eq!(
            plan.diagnostics[0],
            DecodedDiag {
                diag_kind: 1, // DIAG_EXACT
                uuid: UUID_LINE,
                entity_count: 1,
                tolerance: 0.0,
                name: "LineExact".into(),
                reason: String::new(),
            }
        );
        assert_eq!(
            plan.diagnostics[1],
            DecodedDiag {
                diag_kind: 2, // DIAG_APPROXIMATE
                uuid: UUID_APPROX_A,
                entity_count: 1,
                tolerance: 0.001,
                name: "A".into(),
                reason: String::new(),
            }
        );
        assert_eq!(
            plan.message,
            format!(
                "Exported 2 DXF entities to out.dxf (in {unit_lower}, $INSUNITS {want_insunits}). APPROXIMATE (polyline within 0.001 {unit_lower}): A"
            )
        );
        assert!(!plan.message.contains("LineExact"));

        // Round-trip a LINE at point(1, 2, 3) through the real DXF encoder and independent reader24.
        let R24Value::Map(root) =
            emit_and_decode_line_dxf(unit, &plan, [1.0, 2.0, 3.0], [4.0, 5.0, 6.0])
        else {
            panic!("expected root map");
        };
        let Some(R24Value::Int(decoded_insunits)) = root.get("insunits") else {
            panic!("missing insunits");
        };
        assert_eq!(*decoded_insunits, want_insunits);
        let Some(R24Value::List(ents)) = root.get("entities") else {
            panic!("missing entities");
        };
        let R24Value::Map(line_map) = &ents[0] else {
            panic!("expected LINE map");
        };
        let Some(R24Value::Point(p0)) = line_map.get("p0") else {
            panic!("missing p0");
        };
        assert_eq!(
            *p0,
            [1.0, 2.0, 3.0],
            "point(1,2,3) must stay unchanged in {unit}"
        );
        assert_eq!(plan.coord_scale, 1.0);
        let Some(R24Value::Map(layer_tc)) = root.get("layer_true_colors") else {
            panic!("missing layer_true_colors");
        };
        assert!(matches!(layer_tc.get("Cut"), Some(R24Value::Int(0xFF0000))));

        // Release once, then verify stale token returns ABSENT.
        assert_eq!(narwhal_dxf_export_plan_release_v1(tok), 0);
        assert_eq!(narwhal_dxf_export_plan_release_v1(tok), 1);
        assert_eq!(
            unsafe { narwhal_dxf_export_plan_read_v1(tok, null_mut(), 0) },
            -1
        );
    }
}

#[test]
fn layers_deduplicate_keep_first_seen_order_and_handle_skipped_refused_unitless() {
    let reason = b"cannot approximate curve";
    let items = [
        item_written(UUID_LINE, true, 1, b"", b"", [1, 2, 3], [0.0, 0.0, 0.0]),
        item_written(
            UUID_APPROX_A,
            false,
            2,
            b"ApproxA",
            b"0",
            [10, 20, 30],
            [0.2, 0.4, 0.6],
        ),
        DxfExportItemV1 {
            abi_version: 1,
            record_size: ITEM_SIZE,
            uuid: UUID_SKIPPED,
            kind: 2,
            exact: 0,
            entity_count: 0,
            name: b"Solid1".as_ptr(),
            name_len: 6,
            layer: null(),
            layer_len: 0,
            layer_rgb: [0; 4],
            reserved: 0,
            display_rgb: [0.0; 3],
            reason: null(),
            reason_len: 0,
        },
        DxfExportItemV1 {
            abi_version: 1,
            record_size: ITEM_SIZE,
            uuid: UUID_REFUSED,
            kind: 3,
            exact: 0,
            entity_count: 0,
            name: b"BadCrv".as_ptr(),
            name_len: 6,
            layer: null(),
            layer_len: 0,
            layer_rgb: [0; 4],
            reserved: 0,
            display_rgb: [0.0; 3],
            reason: reason.as_ptr(),
            reason_len: reason.len() as u64,
        },
    ];
    let unit = b"Furlongs";
    let path = b"mix.dxf";
    let req = DxfExportPlanPrepareV1 {
        abi_version: 1,
        record_size: PREPARE_SIZE,
        items: items.as_ptr(),
        item_count: items.len() as u64,
        items_byte_len: (items.len() as u64) * u64::from(ITEM_SIZE),
        unit: unit.as_ptr(),
        unit_len: unit.len() as u64,
        unit_mode: 1,
        reserved: [0; 7],
        tolerance: 0.05,
        path: path.as_ptr(),
        path_len: path.len() as u64,
    };
    let mut tok = 0u64;
    assert_eq!(
        unsafe { narwhal_dxf_export_plan_prepare_v1(&req, &mut tok) },
        0
    );
    let plan = read_plan_via_maybe_uninit(tok);
    assert_eq!(plan.insunits, 0);
    assert_eq!(plan.measurement, -1);
    assert_eq!(plan.layers.len(), 1);
    assert_eq!(plan.layers[0].name, "0");
    assert_eq!(plan.layers[0].color, 0x10A_141E);
    assert_eq!(plan.total_entities, 3);
    assert_eq!(plan.item_plans.len(), 2);
    assert_eq!(plan.item_plans[0].input_index, 0);
    assert_eq!(plan.item_plans[1].input_index, 1);
    assert_eq!(plan.diagnostics[0].name, "object");
    assert_eq!(plan.diagnostics[2].diag_kind, 3);
    assert_eq!(plan.diagnostics[3].diag_kind, 4);
    assert_eq!(plan.diagnostics[3].reason, "cannot approximate curve");
    assert_eq!(
        plan.message,
        "Exported 3 DXF entities to mix.dxf (in furlongs; DXF has no code for it, so the file is unitless). APPROXIMATE (polyline within 0.05 furlongs): ApproxA. NOT written (DXF export writes curves only): Solid1. Cannot approximate curve: BadCrv"
    );
    assert_eq!(narwhal_dxf_export_plan_release_v1(tok), 0);
}

#[test]
fn mixed_skipped_written_refused_written_preserves_written_order_and_metadata() {
    let items = [
        DxfExportItemV1 {
            abi_version: 1,
            record_size: ITEM_SIZE,
            uuid: UUID_SKIPPED,
            kind: 2,
            exact: 0,
            entity_count: 0,
            name: b"S".as_ptr(),
            name_len: 1,
            layer: null(),
            layer_len: 0,
            layer_rgb: [0; 4],
            reserved: 0,
            display_rgb: [0.0; 3],
            reason: null(),
            reason_len: 0,
        },
        item_written(
            UUID_LINE,
            true,
            1,
            b"A",
            b"RedLayer",
            [255, 0, 0],
            [1.0, 0.0, 0.0],
        ),
        DxfExportItemV1 {
            abi_version: 1,
            record_size: ITEM_SIZE,
            uuid: UUID_REFUSED,
            kind: 3,
            exact: 0,
            entity_count: 0,
            name: b"R".as_ptr(),
            name_len: 1,
            layer: null(),
            layer_len: 0,
            layer_rgb: [0; 4],
            reserved: 0,
            display_rgb: [0.0; 3],
            reason: b"refused".as_ptr(),
            reason_len: 7,
        },
        item_written(
            UUID_APPROX_A,
            false,
            2,
            b"B",
            b"BlueLayer",
            [0, 0, 255],
            [0.0, 0.0, 1.0],
        ),
    ];
    let req = DxfExportPlanPrepareV1 {
        abi_version: 1,
        record_size: PREPARE_SIZE,
        items: items.as_ptr(),
        item_count: items.len() as u64,
        items_byte_len: (items.len() as u64) * u64::from(ITEM_SIZE),
        unit: b"Millimeters".as_ptr(),
        unit_len: 11,
        unit_mode: 1,
        reserved: [0; 7],
        tolerance: 0.001,
        path: b"mixed.dxf".as_ptr(),
        path_len: 9,
    };
    let mut tok = 0u64;
    assert_eq!(
        unsafe { narwhal_dxf_export_plan_prepare_v1(&req, &mut tok) },
        0
    );
    let plan = read_plan_via_maybe_uninit(tok);
    assert_eq!(plan.item_plans.len(), 2);
    assert_eq!(plan.item_plans[0].uuid, UUID_LINE);
    assert_eq!(plan.item_plans[0].input_index, 1);
    assert_eq!(plan.item_plans[0].layer, "RedLayer");
    assert_eq!(plan.item_plans[0].true_color, 0xFF0000);
    assert_eq!(plan.item_plans[1].uuid, UUID_APPROX_A);
    assert_eq!(plan.item_plans[1].input_index, 3);
    assert_eq!(plan.item_plans[1].layer, "BlueLayer");
    assert_eq!(plan.item_plans[1].true_color, 0x0000FF);
    assert_eq!(narwhal_dxf_export_plan_release_v1(tok), 0);
}

#[test]
fn all_refused_or_empty_exports_produce_non_exportable_error_plan() {
    let reason = b"curve record unread";
    let refused_item = DxfExportItemV1 {
        abi_version: 1,
        record_size: ITEM_SIZE,
        uuid: UUID_REFUSED,
        kind: 3,
        exact: 0,
        entity_count: 0,
        name: b"Bad1".as_ptr(),
        name_len: 4,
        layer: null(),
        layer_len: 0,
        layer_rgb: [0; 4],
        reserved: 0,
        display_rgb: [0.0; 3],
        reason: reason.as_ptr(),
        reason_len: reason.len() as u64,
    };
    let req_refused = DxfExportPlanPrepareV1 {
        abi_version: 1,
        record_size: PREPARE_SIZE,
        items: &refused_item,
        item_count: 1,
        items_byte_len: u64::from(ITEM_SIZE),
        unit: b"Millimeters".as_ptr(),
        unit_len: 11,
        unit_mode: 1,
        reserved: [0; 7],
        tolerance: 0.001,
        path: b"x.dxf".as_ptr(),
        path_len: 5,
    };
    let mut tok = 0u64;
    assert_eq!(
        unsafe { narwhal_dxf_export_plan_prepare_v1(&req_refused, &mut tok) },
        0
    );
    let plan = read_plan_via_maybe_uninit(tok);
    assert!(!plan.exportable);
    assert_eq!(
        plan.message,
        "nothing to export -- curve record unread: Bad1"
    );
    assert_eq!(narwhal_dxf_export_plan_release_v1(tok), 0);

    // 0 items -> empty curve message.
    let req_empty = DxfExportPlanPrepareV1 {
        abi_version: 1,
        record_size: PREPARE_SIZE,
        items: null(),
        item_count: 0,
        items_byte_len: 0,
        unit: null(),
        unit_len: 0,
        unit_mode: 0,
        reserved: [0; 7],
        tolerance: 0.01,
        path: b"empty.dxf".as_ptr(),
        path_len: 9,
    };
    assert_eq!(
        unsafe { narwhal_dxf_export_plan_prepare_v1(&req_empty, &mut tok) },
        0
    );
    let plan2 = read_plan_via_maybe_uninit(tok);
    assert!(!plan2.exportable);
    assert_eq!(plan2.insunits, 4);
    assert_eq!(plan2.measurement, -1);
    assert_eq!(
        plan2.message,
        "nothing to export -- DXF export writes curves, and no curve was selected (surfaces and solids are not written to DXF yet)"
    );
    assert_eq!(narwhal_dxf_export_plan_release_v1(tok), 0);
}

#[repr(align(8))]
struct AlignedBuf([u8; 256]);

#[test]
fn malformed_abi_pointers_overlap_and_stale_controls_leave_outputs_untouched() {
    let base_item = item_written(UUID_LINE, true, 1, b"L", b"0", [0, 0, 0], [0.0; 3]);
    let base_req = DxfExportPlanPrepareV1 {
        abi_version: 1,
        record_size: PREPARE_SIZE,
        items: &base_item,
        item_count: 1,
        items_byte_len: u64::from(ITEM_SIZE),
        unit: b"Inches".as_ptr(),
        unit_len: 6,
        unit_mode: 1,
        reserved: [0; 7],
        tolerance: 0.001,
        path: b"a.dxf".as_ptr(),
        path_len: 5,
    };

    // Null request / null token / misaligned pointers.
    let mut tok = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_dxf_export_plan_prepare_v1(null(), &mut tok) },
        3
    );
    assert_eq!(tok, SENTINEL_TOKEN);
    assert_eq!(
        unsafe { narwhal_dxf_export_plan_prepare_v1(&base_req, null_mut()) },
        3
    );

    let buf = AlignedBuf([0u8; 256]);
    let unaligned_req = unsafe { buf.0.as_ptr().add(1).cast::<DxfExportPlanPrepareV1>() };
    assert_eq!(
        unsafe { narwhal_dxf_export_plan_prepare_v1(unaligned_req, &mut tok) },
        3
    );
    assert_eq!(tok, SENTINEL_TOKEN);

    let mut u_buf = AlignedBuf([0u8; 256]);
    let unaligned_tok = unsafe { u_buf.0.as_mut_ptr().add(1).cast::<u64>() };
    assert_eq!(
        unsafe { narwhal_dxf_export_plan_prepare_v1(&base_req, unaligned_tok) },
        3
    );

    // Overlap between request/items/unit/path and token.
    let mut aliased_buf = AlignedBuf([0u8; 256]);
    unsafe {
        std::ptr::copy_nonoverlapping(
            (&base_req as *const DxfExportPlanPrepareV1).cast::<u8>(),
            aliased_buf.0.as_mut_ptr(),
            size_of::<DxfExportPlanPrepareV1>(),
        );
    }
    let aliased_req = aliased_buf.0.as_ptr().cast::<DxfExportPlanPrepareV1>();
    let aliased_tok = unsafe { aliased_buf.0.as_mut_ptr().add(16).cast::<u64>() };
    assert_eq!(
        unsafe { narwhal_dxf_export_plan_prepare_v1(aliased_req, aliased_tok) },
        3
    );

    let mut tok_overlap_unit = 0u64;
    let mut overlap_unit_req = base_req;
    overlap_unit_req.unit = (&tok_overlap_unit as *const u64).cast::<u8>();
    overlap_unit_req.unit_len = 4;
    assert_eq!(
        unsafe { narwhal_dxf_export_plan_prepare_v1(&overlap_unit_req, &mut tok_overlap_unit) },
        3
    );
    assert_eq!(tok_overlap_unit, 0);

    // Bad ABI version / record_size / reserved / unit_mode / tolerance / item count overflow.
    for mutate in [
        (|r: &mut DxfExportPlanPrepareV1| r.abi_version = 2) as fn(&mut DxfExportPlanPrepareV1),
        |r| r.record_size = PREPARE_SIZE - 8,
        |r| r.reserved[0] = 1,
        |r| r.unit_mode = 2,
        |r| r.tolerance = 0.0,
        |r| r.tolerance = -0.1,
        |r| r.tolerance = f64::NAN,
        |r| r.tolerance = f64::INFINITY,
        |r| r.items_byte_len = 1,
        |r| r.items = null(),
        |r| {
            r.unit = [0xffu8, 0xfe].as_ptr();
            r.unit_len = 2;
        },
        |r| {
            r.path = b"a\0b".as_ptr();
            r.path_len = 3;
        },
    ] {
        let mut r = base_req;
        mutate(&mut r);
        let mut t = SENTINEL_TOKEN;
        assert_eq!(unsafe { narwhal_dxf_export_plan_prepare_v1(&r, &mut t) }, 3);
        assert_eq!(t, SENTINEL_TOKEN);
    }

    // Count overflow -> LIMIT (5).
    let mut r_overflow = base_req;
    r_overflow.item_count = u64::MAX / u64::from(ITEM_SIZE) + 1;
    let mut t = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_dxf_export_plan_prepare_v1(&r_overflow, &mut t) },
        5
    );
    assert_eq!(t, SENTINEL_TOKEN);

    // Nil UUID, duplicate UUID, bad layer newline, bad display RGB, invalid item version.
    let mut bad_nil = base_item;
    bad_nil.uuid = [0u8; 16];
    let bad_dups = [base_item, base_item];
    let mut bad_layer = base_item;
    bad_layer.layer = b"A\nB".as_ptr();
    bad_layer.layer_len = 3;
    let mut bad_rgb = base_item;
    bad_rgb.display_rgb = [1.5, 0.0, 0.0];
    let mut bad_item_ver = base_item;
    bad_item_ver.abi_version = 9;

    for (slice_ptr, count) in [
        (&bad_nil as *const DxfExportItemV1, 1u64),
        (bad_dups.as_ptr(), 2u64),
        (&bad_layer as *const DxfExportItemV1, 1u64),
        (&bad_rgb as *const DxfExportItemV1, 1u64),
        (&bad_item_ver as *const DxfExportItemV1, 1u64),
    ] {
        let mut r = base_req;
        r.items = slice_ptr;
        r.item_count = count;
        r.items_byte_len = count * u64::from(ITEM_SIZE);
        let mut t = SENTINEL_TOKEN;
        assert_eq!(unsafe { narwhal_dxf_export_plan_prepare_v1(&r, &mut t) }, 3);
        assert_eq!(t, SENTINEL_TOKEN);
    }

    // Read / release negative controls.
    assert_eq!(
        unsafe { narwhal_dxf_export_plan_read_v1(0, null_mut(), 0) },
        -1
    );
    assert_eq!(
        unsafe { narwhal_dxf_export_plan_read_v1(1, null_mut(), 8) },
        -3
    );
    assert_eq!(narwhal_dxf_export_plan_release_v1(0), 1);
    assert_eq!(narwhal_dxf_export_plan_release_v1(u64::MAX), 1);

    assert_eq!(align_of::<DxfExportPlanPrepareV1>(), 8);
}

#[test]
fn concurrent_prepare_read_and_release_drains_cleanly() {
    let handles: Vec<_> = (0u8..8)
        .map(|tid| {
            std::thread::spawn(move || {
                let uuid = [0x20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, tid + 1];
                let name = format!("crv_{tid}");
                let item = item_written(
                    uuid,
                    tid % 2 == 0,
                    1,
                    name.as_bytes(),
                    b"LayerA",
                    [12, 34, 56],
                    [0.1, 0.2, 0.3],
                );
                let unit = b"Millimeters";
                let path = b"concurrent.dxf";
                let req = DxfExportPlanPrepareV1 {
                    abi_version: 1,
                    record_size: PREPARE_SIZE,
                    items: &item,
                    item_count: 1,
                    items_byte_len: u64::from(ITEM_SIZE),
                    unit: unit.as_ptr(),
                    unit_len: unit.len() as u64,
                    unit_mode: 1,
                    reserved: [0; 7],
                    tolerance: 0.001,
                    path: path.as_ptr(),
                    path_len: path.len() as u64,
                };
                let mut tok = 0u64;
                assert_eq!(
                    unsafe { narwhal_dxf_export_plan_prepare_v1(&req, &mut tok) },
                    0
                );
                assert_ne!(tok, 0);
                let plan = read_plan_via_maybe_uninit(tok);
                assert_eq!(plan.insunits, 4);
                assert_eq!(plan.coord_scale, 1.0);
                let mut rel = narwhal_dxf_export_plan_release_v1(tok);
                while rel == 2 {
                    std::thread::yield_now();
                    rel = narwhal_dxf_export_plan_release_v1(tok);
                }
                assert_eq!(rel, 0);
                assert_eq!(narwhal_dxf_export_plan_release_v1(tok), 1);
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
}
