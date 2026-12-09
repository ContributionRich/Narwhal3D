//! DXF writer/reader format, round-trip, LWPOLYLINE, SPLINE, true-color,
//! refusal, and `dxf_approx_points` malformed-ABI cases retired from
//! `spike/test_dxf_writer.py`, `spike/test_dxf_reader.py`,
//! `spike/test_native_dxf.py`, and the malformed-call section of
//! `spike/test_dxf_approx.py`.

use std::collections::BTreeMap;

use narwhal_pure_core::dxf::*;
use narwhal_pure_core::dxf_approx::narwhal_pure_core_dxf_approx_points;

struct WriterSpec {
    names: Vec<u8>,
    lengths: Vec<i64>,
    layers: Vec<DxfOwnedLayer>,
    entities: Vec<DxfOwnedEntity>,
    nums: Vec<f64>,
}

impl WriterSpec {
    fn new() -> Self {
        Self {
            names: Vec::new(),
            lengths: Vec::new(),
            layers: Vec::new(),
            entities: Vec::new(),
            nums: Vec::new(),
        }
    }

    fn intern(&mut self, s: &[u8]) -> i64 {
        let id = self.lengths.len() as i64;
        self.names.extend_from_slice(s);
        self.lengths.push(s.len() as i64);
        id
    }

    fn add_layer(&mut self, name: &[u8], color: i64) -> i64 {
        let id = self.intern(name);
        self.layers.push(DxfOwnedLayer { name: id, color });
        id
    }

    fn encode(&self) -> Result<Vec<u8>, i32> {
        let input = DxfOwnedInput {
            version: 2,
            names: self.names.as_ptr(),
            names_len: self.names.len(),
            lengths: self.lengths.as_ptr(),
            names_count: self.lengths.len(),
            layers: self.layers.as_ptr(),
            layer_count: self.layers.len(),
            entities: self.entities.as_ptr(),
            entity_count: self.entities.len(),
            nums: self.nums.as_ptr(),
            nums_len: self.nums.len(),
            unit: std::ptr::null(),
            unit_len: 0,
            unit_mode: 0,
        };
        let mut cap = 0usize;
        let mut diag = [0i64; 3];
        let rc =
            unsafe { narwhal_pure_core_dxf_owned_capacity(&input, &mut cap, diag.as_mut_ptr()) };
        if rc != 0 {
            return Err(rc);
        }
        let mut out = vec![0xa5u8; cap];
        let (mut written, mut encoding) = (-1i64, -1i64);
        let rc = unsafe {
            narwhal_pure_core_dxf_owned_encode(
                &input,
                out.as_mut_ptr(),
                out.len(),
                &mut written,
                &mut encoding,
                diag.as_mut_ptr(),
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        assert_eq!(encoding, 0);
        out.truncate(written as usize);
        Ok(out)
    }
}

fn entity(
    kind: i64,
    name: i64,
    color: i64,
    points: i64,
    closed: i64,
    true_color: i64,
) -> DxfOwnedEntity {
    DxfOwnedEntity {
        kind,
        name,
        color,
        points,
        closed,
        true_color,
        label: name,
    }
}

fn dxf_pairs(bytes: &[u8]) -> Vec<(&str, &str)> {
    let text = std::str::from_utf8(bytes).expect("ASCII DXF");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len() % 2, 0, "odd line count {}", lines.len());
    lines.chunks_exact(2).map(|c| (c[0], c[1])).collect()
}

fn entity_block<'a>(pairs: &[(&'a str, &'a str)], name: &str) -> Vec<(&'a str, &'a str)> {
    let start = pairs.iter().position(|p| *p == ("0", name)).expect(name);
    let mut end = start + 1;
    while end < pairs.len() && pairs[end].0 != "0" {
        end += 1;
    }
    pairs[start..end].to_vec()
}

/// Minimal typed-protocol value decoded from `narwhal_pure_core_dxf_reader24_decode`.
#[derive(Debug, PartialEq)]
enum Val {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Vec<u8>),
    Tuple3([f64; 3]),
    List(Vec<Val>),
    Dict(Vec<(String, Val)>),
}

impl Val {
    fn as_dict(&self) -> &[(String, Val)] {
        match self {
            Val::Dict(entries) => entries,
            other => panic!("expected dict, got {other:?}"),
        }
    }

    fn get(&self, key: &str) -> &Val {
        self.as_dict()
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
            .unwrap_or_else(|| panic!("missing key {key:?} in {self:?}"))
    }

    fn as_list(&self) -> &[Val] {
        match self {
            Val::List(items) => items,
            other => panic!("expected list, got {other:?}"),
        }
    }

    fn as_str(&self) -> &str {
        match self {
            Val::Str(bytes) => std::str::from_utf8(bytes).unwrap(),
            other => panic!("expected str, got {other:?}"),
        }
    }

    fn as_int(&self) -> i64 {
        match self {
            Val::Int(n) => *n,
            other => panic!("expected int, got {other:?}"),
        }
    }

    fn as_bool(&self) -> bool {
        match self {
            Val::Bool(b) => *b,
            other => panic!("expected bool, got {other:?}"),
        }
    }

    fn as_f64(&self) -> f64 {
        match self {
            Val::Float(v) => *v,
            other => panic!("expected float, got {other:?}"),
        }
    }

    fn as_tuple3(&self) -> [f64; 3] {
        match self {
            Val::Tuple3(v) => *v,
            other => panic!("expected tuple3, got {other:?}"),
        }
    }
}

fn parse_val(buf: &[u8], off: &mut usize) -> Val {
    let tag = buf[*off];
    *off += 1;
    match tag {
        0 => Val::None,
        1 => Val::Bool(false),
        2 => Val::Bool(true),
        3 => {
            let v = i64::from_le_bytes(buf[*off..*off + 8].try_into().unwrap());
            *off += 8;
            Val::Int(v)
        }
        5 => {
            let v = f64::from_le_bytes(buf[*off..*off + 8].try_into().unwrap());
            *off += 8;
            Val::Float(v)
        }
        6 => {
            let n = u64::from_le_bytes(buf[*off..*off + 8].try_into().unwrap()) as usize;
            *off += 8;
            let bytes = buf[*off..*off + n].to_vec();
            *off += n;
            Val::Str(bytes)
        }
        7 => {
            let n = u64::from_le_bytes(buf[*off..*off + 8].try_into().unwrap()) as usize;
            *off += 8;
            let mut items = Vec::with_capacity(n);
            for _ in 0..n {
                items.push(parse_val(buf, off));
            }
            Val::List(items)
        }
        8 => {
            let x = f64::from_le_bytes(buf[*off..*off + 8].try_into().unwrap());
            let y = f64::from_le_bytes(buf[*off + 8..*off + 16].try_into().unwrap());
            let z = f64::from_le_bytes(buf[*off + 16..*off + 24].try_into().unwrap());
            *off += 24;
            Val::Tuple3([x, y, z])
        }
        9 => {
            let n = u64::from_le_bytes(buf[*off..*off + 8].try_into().unwrap()) as usize;
            *off += 8;
            let mut items = Vec::with_capacity(n);
            for _ in 0..n {
                let v = f64::from_le_bytes(buf[*off..*off + 8].try_into().unwrap());
                *off += 8;
                items.push(Val::Float(v));
            }
            Val::List(items)
        }
        10 => {
            let n = u64::from_le_bytes(buf[*off..*off + 8].try_into().unwrap()) as usize;
            *off += 8;
            let mut items = Vec::with_capacity(n);
            for _ in 0..n {
                let x = f64::from_le_bytes(buf[*off..*off + 8].try_into().unwrap());
                let y = f64::from_le_bytes(buf[*off + 8..*off + 16].try_into().unwrap());
                let z = f64::from_le_bytes(buf[*off + 16..*off + 24].try_into().unwrap());
                *off += 24;
                items.push(Val::Tuple3([x, y, z]));
            }
            Val::List(items)
        }
        11 => {
            let n = u64::from_le_bytes(buf[*off..*off + 8].try_into().unwrap()) as usize;
            *off += 8;
            let mut entries = Vec::with_capacity(n);
            for _ in 0..n {
                let k = match parse_val(buf, off) {
                    Val::Str(b) => String::from_utf8(b).unwrap(),
                    other => panic!("non-string dict key {other:?}"),
                };
                let v = parse_val(buf, off);
                entries.push((k, v));
            }
            Val::Dict(entries)
        }
        other => panic!("unexpected reader24 tag {other}"),
    }
}

fn decode_reader24(data: &[u8]) -> Result<Val, (i32, i64)> {
    let mut cap = 8192usize;
    loop {
        let mut out = vec![0u8; cap];
        let mut written = 0usize;
        let mut diag = DxfReader24Diagnostic::default();
        let rc = unsafe {
            narwhal_pure_core_dxf_reader24_decode(
                data.as_ptr(),
                data.len(),
                4300,
                out.as_mut_ptr(),
                out.len(),
                &mut written,
                &mut diag,
            )
        };
        if rc == 1 {
            cap = diag.required;
            continue;
        }
        if rc != 0 {
            return Err((rc, diag.code));
        }
        assert_eq!(&out[..8], b"DXFR24\0\x01");
        let mut off = 8usize;
        let val = parse_val(&out[..written], &mut off);
        assert_eq!(off, written);
        return Ok(val);
    }
}

fn writer_four_entities_spec(explicit_walls_only: bool) -> WriterSpec {
    let mut s = WriterSpec::new();
    let walls = if explicit_walls_only {
        s.add_layer(b"walls", 1)
    } else {
        s.intern(b"walls")
    };
    let zero = s.intern(b"0");
    // LINE (0,0,0)->(10,10,0), layer "0", color 7
    s.entities.push(entity(0, zero, 7, 0, 0, 0));
    s.nums.extend_from_slice(&[0.0, 0.0, 0.0, 10.0, 10.0, 0.0]);
    // CIRCLE center (30,20,0), r=5, layer "walls", color 1
    s.entities.push(entity(1, walls, 1, 0, 0, 0));
    s.nums.extend_from_slice(&[30.0, 20.0, 0.0, 5.0]);
    // ARC center (50,20,0), r=5, 0..90 deg, layer "0", color 5
    s.entities.push(entity(2, zero, 5, 0, 0, 0));
    s.nums.extend_from_slice(&[50.0, 20.0, 0.0, 5.0, 0.0, 90.0]);
    // POLYLINE 3 pts, closed, layer "0", color 7
    s.entities.push(entity(3, zero, 7, 3, 1, 0));
    s.nums
        .extend_from_slice(&[0.0, 50.0, 0.0, 20.0, 50.0, 0.0, 20.0, 70.0, 0.0]);
    s
}

#[test]
fn writer_r12_header_eof_entities_and_auto_layer_table() {
    let bytes = writer_four_entities_spec(true).encode().unwrap();
    let pr = dxf_pairs(&bytes);

    let ver = pr.iter().position(|p| *p == ("9", "$ACADVER")).unwrap();
    assert_eq!(pr[ver + 1], ("1", "AC1009"));
    let ins = pr.iter().position(|p| *p == ("9", "$INSUNITS")).unwrap();
    assert_eq!(pr[ins + 1], ("70", "4"));
    assert_eq!(pr.last(), Some(&("0", "EOF")));

    let line: BTreeMap<_, _> = entity_block(&pr, "LINE").into_iter().collect();
    assert_eq!(
        (line.get("10"), line.get("20"), line.get("30")),
        (Some(&"0"), Some(&"0"), Some(&"0"))
    );
    assert_eq!(
        (line.get("11"), line.get("21"), line.get("31")),
        (Some(&"10"), Some(&"10"), Some(&"0"))
    );
    assert_eq!((line.get("8"), line.get("62")), (Some(&"0"), Some(&"7")));

    let circle: BTreeMap<_, _> = entity_block(&pr, "CIRCLE").into_iter().collect();
    assert_eq!(
        (circle.get("10"), circle.get("20"), circle.get("30")),
        (Some(&"30"), Some(&"20"), Some(&"0"))
    );
    assert_eq!(circle.get("40"), Some(&"5"));
    assert_eq!(
        (circle.get("8"), circle.get("62")),
        (Some(&"walls"), Some(&"1"))
    );

    let arc: BTreeMap<_, _> = entity_block(&pr, "ARC").into_iter().collect();
    assert_eq!(arc.get("40"), Some(&"5"));
    assert_eq!((arc.get("50"), arc.get("51")), (Some(&"0"), Some(&"90")));
    assert_eq!((arc.get("8"), arc.get("62")), (Some(&"0"), Some(&"5")));

    let p_start = pr.iter().position(|p| *p == ("0", "POLYLINE")).unwrap();
    let p_end = pr[p_start..]
        .iter()
        .position(|p| *p == ("0", "SEQEND"))
        .unwrap()
        + p_start;
    let pblk = &pr[p_start..=p_end];
    assert!(pblk.contains(&("66", "1")));
    assert!(pblk.contains(&("70", "1")));
    assert_eq!(pblk.iter().filter(|p| **p == ("0", "VERTEX")).count(), 3);

    // Caller listed only "walls"; entity layer "0" must also appear in LAYER table.
    let t = pr.iter().position(|p| *p == ("2", "LAYER")).unwrap();
    let e = pr.iter().position(|p| *p == ("0", "ENDTAB")).unwrap();
    let region = &pr[t + 1..e];
    let mut layer_names = Vec::new();
    for (i, &(c, v)) in region.iter().enumerate() {
        if c == "0" && v == "LAYER" {
            layer_names.push(region[i + 1].1);
        }
    }
    assert!(layer_names.contains(&"walls"));
    assert!(layer_names.contains(&"0"));
    let count: usize = region
        .iter()
        .find(|(c, _)| *c == "70")
        .unwrap()
        .1
        .parse()
        .unwrap();
    assert_eq!(count, layer_names.len());
}

#[test]
fn writer_true_color_group_420_refusals_and_cubic_spline() {
    // True color on entity (including black 0) and layer -> AC1027 + group 420.
    let mut s = WriterSpec::new();
    let cut = s.add_layer(b"Cut", 0x100_0000 + 0xFF_0000);
    s.entities.push(entity(0, cut, 0, 0, 0, 1));
    s.nums.extend_from_slice(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    let bytes = s.encode().unwrap();
    let pr = dxf_pairs(&bytes);
    let ver = pr.iter().position(|p| *p == ("9", "$ACADVER")).unwrap();
    assert_eq!(pr[ver + 1], ("1", "AC1027"));
    assert!(pr.contains(&("420", "16711680")));
    assert!(pr.contains(&("420", "0")));

    // Out-of-range true colors (-1 and 0x1000000) are refused.
    for bad in [-1, 0x100_0000] {
        let mut s = WriterSpec::new();
        let zero = s.intern(b"0");
        s.entities.push(entity(0, zero, bad, 0, 0, 1));
        s.nums.extend_from_slice(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        assert_eq!(s.encode(), Err(-41));
    }

    // Cubic Bezier chain (7 control points) -> modern AC1027 degree-3 SPLINE.
    let mut s = WriterSpec::new();
    let cut = s.intern(b"Cut");
    s.entities.push(entity(4, cut, 0xFF_0000, 7, 0, 1));
    s.nums.extend_from_slice(&[
        0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 2.0, 2.0, 0.0, 3.0, 0.0, 0.0, 4.0, -2.0, 0.0, 5.0, -2.0, 0.0,
        6.0, 0.0, 0.0,
    ]);
    let bytes = s.encode().unwrap();
    let pr = dxf_pairs(&bytes);
    let ver = pr.iter().position(|p| *p == ("9", "$ACADVER")).unwrap();
    assert_eq!(pr[ver + 1], ("1", "AC1027"));
    let blk = entity_block(&pr, "SPLINE");
    assert!(blk.contains(&("71", "3")));
    assert!(blk.contains(&("72", "11")));
    assert!(blk.contains(&("73", "7")));
    assert!(blk.contains(&("420", "16711680")));
    let knots: Vec<&str> = blk
        .iter()
        .filter(|(c, _)| *c == "40")
        .map(|(_, v)| *v)
        .collect();
    assert_eq!(
        knots,
        vec!["0", "0", "0", "0", "1", "1", "1", "2", "2", "2", "2"]
    );
    assert_eq!(blk.iter().filter(|(c, _)| *c == "10").count(), 7);
}

#[test]
fn writer_to_reader_round_trip_all_four_types_and_open_closed_polylines() {
    let mut s = WriterSpec::new();
    let cut = s.add_layer(b"cut", 1);
    let drill = s.add_layer(b"drill", 5);
    let arc = s.add_layer(b"arc", 3);
    let poly = s.add_layer(b"poly", 7);
    let box_l = s.add_layer(b"box", 2);
    let _hidden = s.add_layer(b"hidden", 8);

    s.entities.push(entity(0, cut, 1, 0, 0, 0));
    s.nums.extend_from_slice(&[0.0, 0.0, 0.0, 10.0, 0.0, 0.0]);
    s.entities.push(entity(1, drill, 5, 0, 0, 0));
    s.nums.extend_from_slice(&[5.0, 5.0, 0.0, 3.5]);
    s.entities.push(entity(2, arc, 3, 0, 0, 0));
    s.nums.extend_from_slice(&[0.0, 0.0, 0.0, 2.0, 30.0, 120.0]);
    s.entities.push(entity(3, poly, 7, 3, 0, 0));
    s.nums
        .extend_from_slice(&[0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 4.0, 4.0, 0.0]);
    s.entities.push(entity(3, box_l, 2, 4, 1, 0));
    s.nums
        .extend_from_slice(&[1.0, 1.0, 0.0, 3.0, 1.0, 0.0, 3.0, 3.0, 0.0, 1.0, 3.0, 0.0]);

    let bytes = s.encode().unwrap();
    let got = decode_reader24(&bytes).unwrap();
    assert_eq!(got.get("insunits").as_int(), 4);
    assert!(got.get("skipped").as_dict().is_empty());

    let layers: BTreeMap<String, i64> = got
        .get("layers")
        .as_dict()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_int()))
        .collect();
    assert_eq!(
        layers,
        BTreeMap::from([
            ("arc".into(), 3),
            ("box".into(), 2),
            ("cut".into(), 1),
            ("drill".into(), 5),
            ("hidden".into(), 8),
            ("poly".into(), 7),
        ])
    );

    let ents = got.get("entities").as_list();
    assert_eq!(ents.len(), 5);

    assert_eq!(ents[0].get("type").as_str(), "LINE");
    assert_eq!(ents[0].get("layer").as_str(), "cut");
    assert_eq!(ents[0].get("color").as_int(), 1);
    assert_eq!(ents[0].get("p0").as_tuple3(), [0.0, 0.0, 0.0]);
    assert_eq!(ents[0].get("p1").as_tuple3(), [10.0, 0.0, 0.0]);

    assert_eq!(ents[1].get("type").as_str(), "CIRCLE");
    assert_eq!(ents[1].get("layer").as_str(), "drill");
    assert_eq!(ents[1].get("color").as_int(), 5);
    assert_eq!(ents[1].get("center").as_tuple3(), [5.0, 5.0, 0.0]);
    assert_eq!(ents[1].get("radius").as_f64(), 3.5);

    assert_eq!(ents[2].get("type").as_str(), "ARC");
    assert_eq!(ents[2].get("layer").as_str(), "arc");
    assert_eq!(ents[2].get("color").as_int(), 3);
    assert_eq!(ents[2].get("center").as_tuple3(), [0.0, 0.0, 0.0]);
    assert_eq!(ents[2].get("radius").as_f64(), 2.0);
    assert_eq!(ents[2].get("start_deg").as_f64(), 30.0);
    assert_eq!(ents[2].get("end_deg").as_f64(), 120.0);

    assert_eq!(ents[3].get("type").as_str(), "POLYLINE");
    assert_eq!(ents[3].get("layer").as_str(), "poly");
    assert_eq!(ents[3].get("color").as_int(), 7);
    assert!(!ents[3].get("closed").as_bool());
    assert_eq!(
        ents[3]
            .get("points")
            .as_list()
            .iter()
            .map(Val::as_tuple3)
            .collect::<Vec<_>>(),
        vec![[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 4.0, 0.0]]
    );

    assert_eq!(ents[4].get("type").as_str(), "POLYLINE");
    assert_eq!(ents[4].get("layer").as_str(), "box");
    assert_eq!(ents[4].get("color").as_int(), 2);
    assert!(ents[4].get("closed").as_bool());
    assert_eq!(
        ents[4]
            .get("points")
            .as_list()
            .iter()
            .map(Val::as_tuple3)
            .collect::<Vec<_>>(),
        vec![
            [1.0, 1.0, 0.0],
            [3.0, 1.0, 0.0],
            [3.0, 3.0, 0.0],
            [1.0, 3.0, 0.0],
        ]
    );
}

#[test]
fn reader_lwpolyline_closed_open_bulge_and_skipped_entities() {
    // Closed LWPOLYLINE
    let closed = decode_reader24(
        b"0\nSECTION\n2\nENTITIES\n\
          0\nLWPOLYLINE\n8\nlayer1\n62\n5\n70\n1\n\
          10\n0.0\n20\n0.0\n30\n0.0\n\
          10\n10.0\n20\n0.0\n30\n0.0\n\
          10\n10.0\n20\n10.0\n30\n0.0\n\
          10\n0.0\n20\n10.0\n30\n0.0\n\
          0\nENDSEC\n",
    )
    .unwrap();
    let e = &closed.get("entities").as_list()[0];
    assert_eq!(e.get("type").as_str(), "LWPOLYLINE");
    assert!(e.get("closed").as_bool());
    assert_eq!(e.get("layer").as_str(), "layer1");
    assert_eq!(e.get("color").as_int(), 5);
    assert_eq!(
        e.get("points")
            .as_list()
            .iter()
            .map(Val::as_tuple3)
            .collect::<Vec<_>>(),
        vec![
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
        ]
    );
    assert!(closed.get("skipped").as_dict().is_empty());

    // Open LWPOLYLINE with default z=0
    let open = decode_reader24(
        b"0\nSECTION\n2\nENTITIES\n\
          0\nLWPOLYLINE\n8\nlayer1\n70\n0\n\
          10\n0.0\n20\n0.0\n\
          10\n5.0\n20\n0.0\n\
          10\n5.0\n20\n3.0\n30\n2.5\n\
          0\nENDSEC\n",
    )
    .unwrap();
    let e = &open.get("entities").as_list()[0];
    assert!(!e.get("closed").as_bool());
    assert_eq!(
        e.get("points")
            .as_list()
            .iter()
            .map(Val::as_tuple3)
            .collect::<Vec<_>>(),
        vec![[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [5.0, 3.0, 2.5]]
    );

    // Bulge dropped and counted in skipped["bulge"] = 2; vertices survive.
    let bulge = decode_reader24(
        b"0\nSECTION\n2\nENTITIES\n\
          0\nLWPOLYLINE\n8\nlayer1\n70\n1\n\
          10\n0.0\n20\n0.0\n42\n0.5\n\
          10\n10.0\n20\n0.0\n42\n-0.25\n\
          10\n10.0\n20\n10.0\n\
          0\nENDSEC\n",
    )
    .unwrap();
    assert_eq!(bulge.get("skipped").get("bulge").as_int(), 2);
    assert_eq!(
        bulge.get("entities").as_list()[0]
            .get("points")
            .as_list()
            .iter()
            .map(Val::as_tuple3)
            .collect::<Vec<_>>(),
        vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]]
    );

    // INSERT / TEXT / POINT counted in skipped
    let skip = decode_reader24(
        b"0\nSECTION\n2\nENTITIES\n\
          0\nLINE\n8\ncut\n62\n1\n\
          10\n0.0\n20\n0.0\n30\n0.0\n\
          11\n10.0\n21\n0.0\n31\n0.0\n\
          0\nINSERT\n8\nlayer1\n2\nmyblock\n10\n5.0\n20\n5.0\n30\n0.0\n\
          0\nTEXT\n8\nlayer1\n10\n1.0\n20\n1.0\n1\nhi\n\
          0\nPOINT\n10\n2.0\n20\n2.0\n\
          0\nENDSEC\n",
    )
    .unwrap();
    assert_eq!(skip.get("entities").as_list().len(), 1);
    assert_eq!(skip.get("skipped").get("INSERT").as_int(), 1);
    assert_eq!(skip.get("skipped").get("TEXT").as_int(), 1);
    assert_eq!(skip.get("skipped").get("POINT").as_int(), 1);
}

#[test]
fn reader_no_insunits_modern_spline_layer_code0_true_color_and_refusals() {
    // Missing $INSUNITS -> None
    let nouns = decode_reader24(
        b"0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1009\n0\nENDSEC\n\
          0\nSECTION\n2\nENTITIES\n\
          0\nLINE\n10\n0.0\n20\n0.0\n30\n0.0\n11\n1.0\n21\n1.0\n31\n0.0\n\
          0\nENDSEC\n",
    )
    .unwrap();
    assert_eq!(nouns.get("insunits"), &Val::None);

    // Binary DXF sentinel refused
    let (rc, _) = decode_reader24(b"AutoCAD Binary DXF\r\n\x1a\0").unwrap_err();
    assert_eq!(rc, -100);

    // Truncated DXF (code with no value) refused
    let (rc, _) = decode_reader24(b"0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\n").unwrap_err();
    assert_eq!(rc, -101);

    // Modern AC1027 LINE
    let modern = decode_reader24(
        b"0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1027\n0\nENDSEC\n\
          0\nSECTION\n2\nENTITIES\n\
          0\nLINE\n10\n0\n20\n0\n30\n0\n11\n1\n21\n2\n31\n0\n\
          0\nENDSEC\n",
    )
    .unwrap();
    let l = &modern.get("entities").as_list()[0];
    assert_eq!(l.get("p1").as_tuple3(), [1.0, 2.0, 0.0]);

    // Modern AC1027 SPLINE + HATCH skipped
    let spline_doc = decode_reader24(
        b"0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1027\n0\nENDSEC\n\
          0\nSECTION\n2\nENTITIES\n\
          0\nSPLINE\n8\ncut\n62\n1\n420\n16711680\n\
          70\n9\n71\n3\n72\n8\n73\n4\n74\n0\n\
          40\n0\n40\n0\n40\n0\n40\n0\n40\n1\n40\n1\n40\n1\n40\n1\n\
          10\n0\n20\n0\n30\n0\n10\n1\n20\n0\n30\n0\n\
          10\n1\n20\n1\n30\n0\n10\n0\n20\n0\n30\n0\n\
          0\nHATCH\n8\ncut\n0\nENDSEC\n",
    )
    .unwrap();
    let sp = &spline_doc.get("entities").as_list()[0];
    assert_eq!(sp.get("type").as_str(), "SPLINE");
    assert_eq!(sp.get("layer").as_str(), "cut");
    assert_eq!(sp.get("degree").as_int(), 3);
    assert!(sp.get("closed").as_bool());
    assert_eq!(sp.get("color").as_int(), 7);
    assert_eq!(sp.get("true_color").as_int(), 0xFF_0000);
    assert_eq!(
        sp.get("knots")
            .as_list()
            .iter()
            .map(Val::as_f64)
            .collect::<Vec<_>>(),
        vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0]
    );
    assert_eq!(
        sp.get("points")
            .as_list()
            .iter()
            .map(Val::as_tuple3)
            .collect::<Vec<_>>(),
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
        ]
    );
    assert!(sp.get("weights").as_list().is_empty());
    assert_eq!(spline_doc.get("skipped").get("HATCH").as_int(), 1);

    // LAYER records stop at code 0 and entity true colors (including 0) survive
    let tc = decode_reader24(
        b"0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n\
          0\nLAYER\n2\nRegister\n62\n51\n6\nContinuous\n\
          0\nLAYER\n2\nCut\n62\n91\n6\nContinuous\n0\nENDTAB\n0\nENDSEC\n\
          0\nSECTION\n2\nENTITIES\n\
          0\nLINE\n8\nCut\n62\n1\n420\n16711680\n\
          10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n\
          0\nLINE\n8\nRegister\n62\n7\n420\n0\n\
          10\n0\n20\n0\n30\n0\n11\n0\n21\n1\n31\n0\n\
          0\nENDSEC\n",
    )
    .unwrap();
    assert_eq!(tc.get("layers").get("Register").as_int(), 51);
    assert_eq!(tc.get("layers").get("Cut").as_int(), 91);
    assert!(tc.get("layer_true_colors").as_dict().is_empty());
    let ents = tc.get("entities").as_list();
    assert_eq!(ents[0].get("layer").as_str(), "Cut");
    assert_eq!(ents[0].get("color").as_int(), 7);
    assert_eq!(ents[0].get("true_color").as_int(), 0xFF_0000);
    assert_eq!(ents[1].get("layer").as_str(), "Register");
    assert_eq!(ents[1].get("color").as_int(), 7);
    assert_eq!(ents[1].get("true_color").as_int(), 0x00_0000);
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[4 * i..4 * i + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    h.iter().map(|w| format!("{w:08x}")).collect()
}

fn golden_lf(raw: &[u8]) -> Vec<u8> {
    if cfg!(windows) {
        let mut out = Vec::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == b'\r' && raw.get(i + 1) == Some(&b'\n') {
                i += 1;
                continue;
            }
            out.push(raw[i]);
            i += 1;
        }
        out
    } else {
        raw.to_vec()
    }
}

#[test]
fn writer_long_repeated_layer_name_capacity_and_sha256() {
    let mut s = WriterSpec::new();
    let long_name = vec![b'L'; 4096];
    let layer_id = s.add_layer(&long_name, 7);
    for _ in 0..8 {
        s.entities.push(entity(3, layer_id, 7, 200, 1, 0));
        for i in 0..200 {
            s.nums.extend_from_slice(&[i as f64, 0.0, 0.0]);
        }
    }
    let data = s.encode().expect("long_names encode");
    assert_eq!(data.len(), 6_636_481);
    assert_eq!(
        sha256_hex(&data),
        "549632240c397c6e36589321a4ad34575e7387e39bd08c5294d83d115d301519"
    );
}

#[test]
fn writer_remaining_dxf_writer23_golden_captures() {
    // 1. all-aci.dxf
    let mut s = WriterSpec::new();
    let cut = s.intern(b"Cut");
    for color in [0, 1, 7, 255] {
        s.entities.push(entity(0, cut, color, 0, 0, 0));
        s.nums.extend_from_slice(&[0.0, 0.0, 0.0, 1.0, 2.0, 3.0]);
    }
    assert_eq!(
        s.encode().unwrap(),
        golden_lf(include_bytes!("fixtures/dxf_writer23/all-aci.dxf"))
    );

    // 2. signed-exponents.dxf
    let mut s = WriterSpec::new();
    let cut = s.intern(b"Cut");
    s.entities.push(entity(0, cut, 7, 0, 0, 0));
    s.nums
        .extend_from_slice(&[-0.0, 1e-5, 1e100, 5e-324, 100_000_000.0, 1.234_567_895]);
    assert_eq!(
        s.encode().unwrap(),
        golden_lf(include_bytes!("fixtures/dxf_writer23/signed-exponents.dxf"))
    );

    // 3. latin1.dxf (all Latin-1 bytes 1..=255 except \n and \r)
    let mut s = WriterSpec::new();
    for b in 1u8..=255 {
        if b == b'\n' || b == b'\r' {
            continue;
        }
        let mut name = String::from("L");
        name.push(char::from(b));
        let id = s.intern(name.as_bytes());
        s.entities.push(entity(0, id, 7, 0, 0, 0));
        s.nums.extend_from_slice(&[0.0, 0.0, 0.0, 1.0, 2.0, 3.0]);
    }
    assert_eq!(
        s.encode().unwrap(),
        golden_lf(include_bytes!("fixtures/dxf_writer23/latin1.dxf"))
    );

    // 4. poly-open.dxf
    let mut s = WriterSpec::new();
    let cut = s.intern(b"Cut");
    s.entities.push(entity(3, cut, 7, 3, 0, 0));
    s.nums
        .extend_from_slice(&[0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 2.0, 2.0, 0.0]);
    assert_eq!(
        s.encode().unwrap(),
        golden_lf(include_bytes!("fixtures/dxf_writer23/poly-open.dxf"))
    );

    // 5. spline-closed.dxf
    let mut s = WriterSpec::new();
    let cafe = s.intern("Café".as_bytes());
    s.entities.push(entity(4, cafe, 0x12_3456, 7, 1, 1));
    s.nums.extend_from_slice(&[
        0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 2.0, 2.0, 0.0, 3.0, 0.0, 0.0, 4.0, -2.0, 0.0, 5.0, -2.0, 0.0,
        6.0, 0.0, 0.0,
    ]);
    assert_eq!(
        s.encode().unwrap(),
        golden_lf(include_bytes!("fixtures/dxf_writer23/spline-closed.dxf"))
    );
}

#[test]
fn dxf_approx_malformed_abi_calls_write_nothing() {
    let fake = b"not a record";
    let mut out = [-9.0f64; 3000];
    let mut count = [7usize; 2];

    unsafe {
        // Non-finite inputs -> -2
        assert_eq!(
            narwhal_pure_core_dxf_approx_points(
                fake.as_ptr(),
                fake.len(),
                f64::NAN,
                0.0,
                1.0,
                out.as_mut_ptr(),
                1000,
                count.as_mut_ptr(),
            ),
            -2
        );
        assert_eq!(
            narwhal_pure_core_dxf_approx_points(
                fake.as_ptr(),
                fake.len(),
                0.01,
                f64::INFINITY,
                1.0,
                out.as_mut_ptr(),
                1000,
                count.as_mut_ptr(),
            ),
            -2
        );
        assert_eq!(
            narwhal_pure_core_dxf_approx_points(
                fake.as_ptr(),
                fake.len(),
                0.01,
                0.0,
                f64::NAN,
                out.as_mut_ptr(),
                1000,
                count.as_mut_ptr(),
            ),
            -2
        );
        // Unrecognised / truncated record -> 1
        assert_eq!(
            narwhal_pure_core_dxf_approx_points(
                fake.as_ptr(),
                fake.len(),
                0.01,
                0.0,
                1.0,
                out.as_mut_ptr(),
                1000,
                count.as_mut_ptr(),
            ),
            1
        );
        // Null pointers & capacity overflow -> -1
        assert_eq!(
            narwhal_pure_core_dxf_approx_points(
                std::ptr::null(),
                fake.len(),
                0.01,
                0.0,
                1.0,
                out.as_mut_ptr(),
                1000,
                count.as_mut_ptr(),
            ),
            -1
        );
        assert_eq!(
            narwhal_pure_core_dxf_approx_points(
                fake.as_ptr(),
                fake.len(),
                0.01,
                0.0,
                1.0,
                std::ptr::null_mut(),
                1000,
                count.as_mut_ptr(),
            ),
            -1
        );
        assert_eq!(
            narwhal_pure_core_dxf_approx_points(
                fake.as_ptr(),
                fake.len(),
                0.01,
                0.0,
                1.0,
                out.as_mut_ptr(),
                1000,
                std::ptr::null_mut(),
            ),
            -1
        );
        assert_eq!(
            narwhal_pure_core_dxf_approx_points(
                fake.as_ptr(),
                fake.len(),
                0.01,
                0.0,
                1.0,
                out.as_mut_ptr(),
                (usize::MAX / 2) + 1,
                count.as_mut_ptr(),
            ),
            -1
        );
        // Misaligned outputs -> -1
        let misaligned_pts = (out.as_mut_ptr() as *mut u8).add(1) as *mut f64;
        assert_eq!(
            narwhal_pure_core_dxf_approx_points(
                fake.as_ptr(),
                fake.len(),
                0.01,
                0.0,
                1.0,
                misaligned_pts,
                8,
                count.as_mut_ptr(),
            ),
            -1
        );
        let misaligned_cnt = (count.as_mut_ptr() as *mut u8).add(1) as *mut usize;
        assert_eq!(
            narwhal_pure_core_dxf_approx_points(
                fake.as_ptr(),
                fake.len(),
                0.01,
                0.0,
                1.0,
                out.as_mut_ptr(),
                1000,
                misaligned_cnt,
            ),
            -1
        );
        // Overlapping count inside points -> -1
        let overlapping_cnt = out.as_mut_ptr().add(8) as *mut usize;
        assert_eq!(
            narwhal_pure_core_dxf_approx_points(
                fake.as_ptr(),
                fake.len(),
                0.01,
                0.0,
                1.0,
                out.as_mut_ptr(),
                1000,
                overlapping_cnt,
            ),
            -1
        );
        // Overlapping points over record -> -1
        let aligned_rec = out.as_mut_ptr() as *const u8;
        assert_eq!(
            narwhal_pure_core_dxf_approx_points(
                aligned_rec,
                16,
                0.01,
                0.0,
                1.0,
                out.as_mut_ptr(),
                2,
                count.as_mut_ptr(),
            ),
            -1
        );
    }
    assert!(out.iter().all(|v| *v == -9.0));
    assert_eq!(count, [7, 7]);
}
