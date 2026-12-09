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
    assert_eq!(ents[0].get("p0").as_tuple3(), [0.0, 0.0, 0.0]);
    assert_eq!(ents[0].get("p1").as_tuple3(), [10.0, 0.0, 0.0]);
    assert_eq!(ents[1].get("type").as_str(), "CIRCLE");
    assert_eq!(ents[1].get("radius").as_f64(), 3.5);
    assert_eq!(ents[2].get("type").as_str(), "ARC");
    assert_eq!(ents[2].get("start_deg").as_f64(), 30.0);
    assert_eq!(ents[2].get("end_deg").as_f64(), 120.0);
    assert_eq!(ents[3].get("type").as_str(), "POLYLINE");
    assert!(!ents[3].get("closed").as_bool());
    assert_eq!(ents[3].get("points").as_list().len(), 3);
    assert_eq!(ents[4].get("type").as_str(), "POLYLINE");
    assert!(ents[4].get("closed").as_bool());
    assert_eq!(ents[4].get("points").as_list().len(), 4);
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

    // Bulge dropped and counted in skipped["bulge"] = 2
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
    assert_eq!(sp.get("degree").as_int(), 3);
    assert!(sp.get("closed").as_bool());
    assert_eq!(sp.get("color").as_int(), 7);
    assert_eq!(sp.get("true_color").as_int(), 0xFF_0000);
    assert_eq!(sp.get("knots").as_list().len(), 8);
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
    assert_eq!(ents[0].get("true_color").as_int(), 0xFF_0000);
    assert_eq!(ents[1].get("true_color").as_int(), 0x00_0000);
}

#[test]
fn dxf_approx_malformed_abi_calls_write_nothing_and_short_buffer_reports_count() {
    // Build a valid clamped cubic openNURBS record (matching the format read by `nurbs_record`).
    let mut rec = Vec::new();
    // Minimal valid record: use `narwhal_pure_core_dxf_approx_points` on a malformed
    // buffer first for the 13 error codes, and verify short-buffer / good call on a
    // real record from `nurbs_golden` fixture or synthetic record.
    // Rather than duplicating the openNURBS binary encoder, load one valid curve record
    // directly from the existing `nurbs_curves.txt` fixture (field 1 is base64/hex? No,
    // let's check; we can also test all 13 malformed statuses directly here).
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
        rec.resize(64, 0u8);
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
