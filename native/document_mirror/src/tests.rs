use super::*;

const A: &str = "aaaaaaaa-0000-0000-0000-000000000001";
const B: &str = "bbbbbbbb-0000-0000-0000-000000000002";
const C: &str = "cccccccc-0000-0000-0000-000000000003";
const D: &str = "dddddddd-0000-0000-0000-000000000004";
const L0: &str = "11111111-0000-0000-0000-000000000000";

fn record(out: &mut Vec<u8>, kind: u8, fields: &[(u8, Vec<u8>)]) {
    out.push(kind);
    out.push(fields.len() as u8);
    for (tag, bytes) in fields {
        out.push(*tag);
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytes);
    }
}

fn layer(id: &str, name: &str) -> Vec<(u8, Vec<u8>)> {
    vec![
        (TAG_ID, id.into()),
        (TAG_NAME, name.into()),
        (TAG_INDEX, 0i32.to_le_bytes().to_vec()),
        (TAG_PARENT, Vec::new()),
        (TAG_USER_STRINGS, Vec::new()),
        (TAG_LAYER_ARCHIVE, b"layer-archive".to_vec()),
    ]
}

fn object(id: &str, name: &str) -> Vec<(u8, Vec<u8>)> {
    vec![
        (TAG_ID, id.into()),
        (TAG_NAME, name.into()),
        (TAG_INDEX, 0i32.to_le_bytes().to_vec()),
        (TAG_LAYER_ID, L0.into()),
        (TAG_USER_STRINGS, b"\0Narwhal3D:Recipe\0{}".to_vec()),
        (TAG_GEOMETRY_CLASS, b"ON_Brep".to_vec()),
        (TAG_GEOMETRY, b"geometry-archive".to_vec()),
        (TAG_ATTRIBUTES, b"attribute-archive".to_vec()),
    ]
}

fn document() -> Vec<(u8, Vec<u8>)> {
    vec![
        (TAG_SETTINGS, b"settings-archive".to_vec()),
        (TAG_PROPERTIES, b"properties-archive".to_vec()),
        (TAG_USER_STRINGS, b"\0Narwhal3D:Doc\0x".to_vec()),
        (TAG_RDK_XML, b"<xml>rdk</xml>".to_vec()),
    ]
}

fn stream(layers: &[Vec<(u8, Vec<u8>)>], objects: &[Vec<(u8, Vec<u8>)>]) -> Vec<u8> {
    stream_with(&document(), layers, objects)
}

fn stream_with(
    doc: &[(u8, Vec<u8>)],
    layers: &[Vec<(u8, Vec<u8>)>],
    objects: &[Vec<(u8, Vec<u8>)>],
) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&((1 + layers.len() + objects.len()) as u32).to_le_bytes());
    record(&mut out, KIND_DOCUMENT, doc);
    for l in layers {
        record(&mut out, KIND_LAYER, l);
    }
    for o in objects {
        record(&mut out, KIND_OBJECT, o);
    }
    out
}

fn base() -> (Vec<Vec<(u8, Vec<u8>)>>, Vec<Vec<(u8, Vec<u8>)>>) {
    (
        vec![layer(L0, "Default")],
        vec![object(A, "a"), object(B, "b"), object(C, "c")],
    )
}

#[test]
fn identical_streams_compare_equal_and_digest_identically() {
    let (l, o) = base();
    let s = stream(&l, &o);
    assert_eq!(compare(&s, &s.clone()), Ok(None));
    assert_eq!(digests(&s).unwrap(), digests(&s.clone()).unwrap());
    assert_eq!(digests(&s).unwrap().len(), 5 * (1 + 36 + 32));
}

/// Every single field of every kind must reach the digest AND be named in the report.
/// A digest that skipped any field (the mutant this guards) leaves one of these GREEN-equal.
#[test]
fn every_object_field_changes_the_digest_and_is_named() {
    for (slot, tag) in OBJECT_TAGS.iter().enumerate() {
        if *tag == TAG_ID {
            continue;
        }
        let (l, mut o) = base();
        let live = stream(&l, &o);
        o[1][slot].1.push(b'!');
        let mirror = stream(&l, &o);
        assert_ne!(
            digests(&live).unwrap(),
            digests(&mirror).unwrap(),
            "tag {tag} not digested"
        );
        let report = compare(&live, &mirror).unwrap().expect("mismatch expected");
        assert_eq!(
            report,
            format!("object {B} field {} differs", field_name(KIND_OBJECT, *tag))
        );
    }
}

#[test]
fn every_layer_field_changes_the_digest_and_is_named() {
    for (slot, tag) in LAYER_TAGS.iter().enumerate() {
        if *tag == TAG_ID {
            continue;
        }
        let (mut l, o) = base();
        let live = stream(&l, &o);
        l[0][slot].1.push(b'!');
        let mirror = stream(&l, &o);
        let report = compare(&live, &mirror).unwrap().expect("mismatch expected");
        assert_eq!(
            report,
            format!("layer {L0} field {} differs", field_name(KIND_LAYER, *tag))
        );
    }
}

#[test]
fn order_and_membership_are_compared() {
    let (l, o) = base();
    let live = stream(&l, &o);
    let reordered = stream(&l, &[o[0].clone(), o[2].clone(), o[1].clone()]);
    assert_eq!(
        compare(&live, &reordered).unwrap().unwrap(),
        format!("object membership/order differs at position 1: live {B} mirror {C}")
    );
    let missing = stream(&l, &o[..2]);
    assert_eq!(
        compare(&live, &missing).unwrap().unwrap(),
        "object count differs: live 3 mirror 2"
    );
    let no_layer = stream(&[], &o);
    assert_eq!(
        compare(&live, &no_layer).unwrap().unwrap(),
        "layer count differs: live 1 mirror 0"
    );
}

#[test]
fn malformed_streams_are_refused() {
    let (l, o) = base();
    let good = stream(&l, &o);
    assert!(compare(&good[..good.len() - 1], &good).is_err());
    let mut trailing = good.clone();
    trailing.push(0);
    assert!(parse(&trailing).is_err());
    assert!(parse(b"NWOBS01\0\0\0\0\0").is_err());
    let dup = stream(&l, &[o[0].clone(), o[0].clone()]);
    assert_eq!(parse(&dup).unwrap_err(), format!("duplicate object id {A}"));
    let mut skipped = o[0].clone();
    skipped.remove(6);
    assert!(parse(&stream(&l, &[skipped]))
        .unwrap_err()
        .contains("7 fields"));
    let mut bad_id = o[0].clone();
    bad_id[0].1 = b"not-an-id".to_vec();
    assert_eq!(
        parse(&stream(&l, &[bad_id])).unwrap_err(),
        "invalid record id"
    );
    let late_layer = {
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&3u32.to_le_bytes());
        record(&mut out, KIND_DOCUMENT, &document());
        record(&mut out, KIND_OBJECT, &o[0]);
        record(&mut out, KIND_LAYER, &l[0]);
        out
    };
    assert_eq!(
        parse(&late_layer).unwrap_err(),
        "layer record out of stream order"
    );
}

#[test]
fn plan_updates_in_place_edits_without_moving_them() {
    let ops = plan(&[A, B, C], &[A, B, C], &[B]).unwrap();
    assert_eq!(ops, vec![(Op::Update, B)]);
    assert_eq!(plan(&[A, B, C], &[A, B, C], &[]).unwrap(), vec![]);
}

#[test]
fn plan_removes_deleted_and_appends_new() {
    let ops = plan(&[A, B, C], &[A, C, D], &[]).unwrap();
    assert_eq!(ops, vec![(Op::Remove, B), (Op::Append, D)]);
}

/// Undo/compensation re-add a deleted object with the SAME id at the END of the table.
#[test]
fn plan_reappends_readded_ids() {
    let ops = plan(&[A, B, C], &[A, C, B], &[B]).unwrap();
    assert_eq!(ops, vec![(Op::Remove, B), (Op::Append, B)]);
    // Undo of "delete A, B" re-adds both after C, in re-add order.
    let ops = plan(&[A, B, C], &[C, B, A], &[]).unwrap();
    assert_eq!(
        ops,
        vec![
            (Op::Remove, A),
            (Op::Remove, B),
            (Op::Append, B),
            (Op::Append, A)
        ]
    );
    // A new id stops the stable prefix: everything after it is appended in live order.
    let ops = plan(&[A, B], &[A, D, B], &[]).unwrap();
    assert_eq!(ops, vec![(Op::Remove, B), (Op::Append, D), (Op::Append, B)]);
}

/// Applying the plan to the mirror order must reproduce the live order exactly.
#[test]
fn plan_reproduces_live_order_for_all_small_permutations() {
    let ids = [A, B, C, D];
    let mut cases = 0;
    for mask in 0u32..16 {
        let mirror: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|id| mask & (1 << ids.iter().position(|x| x == id).unwrap()) != 0)
            .collect();
        for live_mask in 0u32..16 {
            let members: Vec<&str> = ids
                .iter()
                .copied()
                .filter(|id| live_mask & (1 << ids.iter().position(|x| x == id).unwrap()) != 0)
                .collect();
            for live in permutations(&members) {
                let mut order = mirror.clone();
                for (op, id) in plan(&mirror, &live, &live).unwrap() {
                    match op {
                        Op::Remove => order.retain(|x| *x != id),
                        Op::Append => order.push(id),
                        Op::Update => assert!(order.contains(&id)),
                    }
                }
                assert_eq!(order, live, "mirror {mirror:?}");
                cases += 1;
            }
        }
    }
    assert!(cases > 600);
}

fn permutations<'a>(items: &[&'a str]) -> Vec<Vec<&'a str>> {
    if items.is_empty() {
        return vec![vec![]];
    }
    let mut out = Vec::new();
    for i in 0..items.len() {
        let mut rest = items.to_vec();
        let first = rest.remove(i);
        for mut tail in permutations(&rest) {
            tail.insert(0, first);
            out.push(tail);
        }
    }
    out
}

#[test]
fn plan_refuses_duplicates() {
    assert!(plan(&[A], &[A, A], &[]).is_err());
    assert!(plan(&[A, A], &[A], &[]).is_err());
}

#[test]
fn c_abi_round_trip() {
    let (l, o) = base();
    let live = stream(&l, &o);
    let mut changed = o.clone();
    changed[0][6].1.push(1);
    let mirror = stream(&l, &changed);
    let mut out = NwmBuffer {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
    let code = unsafe {
        nwm_compare(
            live.as_ptr(),
            live.len(),
            mirror.as_ptr(),
            mirror.len(),
            &mut out,
        )
    };
    assert_eq!(code, 1);
    let report = unsafe { std::slice::from_raw_parts(out.ptr, out.len) }.to_vec();
    unsafe { nwm_free(out) };
    assert_eq!(
        report,
        format!("object {A} field geometry differs").into_bytes()
    );
    let ids = [A, B].concat();
    let live_ids = [B, A].concat();
    let mut out = NwmBuffer {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
    let code = unsafe {
        nwm_plan(
            ids.as_ptr(),
            ids.len(),
            live_ids.as_ptr(),
            live_ids.len(),
            std::ptr::null(),
            0,
            &mut out,
        )
    };
    assert_eq!(code, 0);
    let plan = unsafe { std::slice::from_raw_parts(out.ptr, out.len) }.to_vec();
    unsafe { nwm_free(out) };
    assert_eq!(
        plan,
        [b"R".as_slice(), A.as_bytes(), b"A", A.as_bytes()].concat()
    );
    let mut out = NwmBuffer {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
    assert_eq!(
        unsafe { nwm_compare(b"x".as_ptr(), 1, live.as_ptr(), live.len(), &mut out) },
        -1
    );
    unsafe { nwm_free(out) };
}

#[test]
fn every_document_field_changes_the_digest_and_is_named() {
    for (slot, tag) in DOCUMENT_TAGS.iter().enumerate() {
        let (l, o) = base();
        let live = stream(&l, &o);
        let mut doc = document();
        doc[slot].1.push(b'!');
        let mirror = stream_with(&doc, &l, &o);
        assert_ne!(
            digests(&live).unwrap(),
            digests(&mirror).unwrap(),
            "tag {tag} not digested"
        );
        assert_eq!(
            compare(&live, &mirror).unwrap().unwrap(),
            format!("document field {} differs", field_name(KIND_DOCUMENT, *tag))
        );
    }
}

#[test]
fn document_record_is_required_once_and_first() {
    let (l, o) = base();
    let mut none = MAGIC.to_vec();
    none.extend_from_slice(&1u32.to_le_bytes());
    record(&mut none, KIND_LAYER, &l[0]);
    assert_eq!(
        parse(&none).unwrap_err(),
        "exactly one document record is required, first"
    );
    let mut twice = MAGIC.to_vec();
    twice.extend_from_slice(&2u32.to_le_bytes());
    record(&mut twice, KIND_DOCUMENT, &document());
    record(&mut twice, KIND_DOCUMENT, &document());
    assert_eq!(
        parse(&twice).unwrap_err(),
        "exactly one document record is required, first"
    );
    assert!(parse(&stream(&l, &o)).is_ok());
}

#[test]
fn uncarried_tables_are_named_in_order() {
    let inventory = "Layer 3\nModelGeometry 9\nDocument 1\nGroup 2\nFutureTable 1\nDimStyle 1\nPluginUserData 1\n";
    assert_eq!(uncarried(inventory).unwrap(), vec!["FutureTable"]);
    assert_eq!(
        uncarried("RenderContent 2\nGroup 1\nEmbeddedFile 1\nRenderLight 1\nOtherTable 1\n")
            .unwrap(),
        vec!["OtherTable"]
    );
    assert_eq!(
        uncarried("TextStyle 1\nFutureTable 2\nPluginUserData 1\nHatchPattern 3\nOtherTable 0\n")
            .unwrap(),
        vec!["FutureTable"]
    );
    for carried in [
        "Group",
        "RenderMaterial",
        "LinePattern",
        "TextStyle",
        "HatchPattern",
        "InstanceDefinition",
        "Image",
        "TextureMapping",
        "HistoryRecord",
        "SectionStyle",
        "EmbeddedFile",
        "RenderContent",
        "RenderLight",
    ] {
        assert_eq!(
            uncarried(&format!("{carried} 4\n")).unwrap(),
            Vec::<String>::new(),
            "{carried}"
        );
    }
    assert_eq!(
        uncarried("Layer 1\nModelGeometry 0\n").unwrap(),
        Vec::<String>::new()
    );
    assert!(uncarried("Group two\n").is_err());
    assert!(uncarried("Group\n").is_err());
    assert!(uncarried("Gr oup 1\n").is_err());
}

#[test]
fn base64_decodes_exactly_and_refuses_malformed_input() {
    assert_eq!(base64_decode(b"").unwrap(), b"");
    assert_eq!(base64_decode(b"TQ==").unwrap(), b"M");
    assert_eq!(base64_decode(b"TWE=").unwrap(), b"Ma");
    assert_eq!(base64_decode(b"TWFu").unwrap(), b"Man");
    assert_eq!(
        base64_decode(b"M0QgR2VvbWV0cnkgRmlsZSBGb3JtYXQg/+8=").unwrap(),
        b"3D Geometry File Format \xff\xef"
    );
    for bad in [&b"TQ="[..], b"T===", b"TQ==TWFu", b"TW\nu", b"TW*u"] {
        assert!(base64_decode(bad).is_err(), "{bad:?}");
    }
}

const S: &str = "55555555-0000-0000-0000-000000000005";
const P: &str = "66666666-0000-0000-0000-000000000006";

fn dimstyle(id: &str, name: &str) -> Vec<(u8, Vec<u8>)> {
    vec![
        (TAG_ID, id.into()),
        (TAG_NAME, name.into()),
        (TAG_INDEX, 0i32.to_le_bytes().to_vec()),
        (TAG_LAYER_ARCHIVE, b"dimstyle-archive".to_vec()),
    ]
}

fn plugin(id: &str, data: &[u8]) -> Vec<(u8, Vec<u8>)> {
    vec![(TAG_ID, id.into()), (TAG_PLUGIN_DATA, data.to_vec())]
}

/// Generic stream: optional document, layers, dimstyles, plug-ins, objects.
fn full(
    doc: Option<&[(u8, Vec<u8>)]>,
    tables: &[(u8, Vec<(u8, Vec<u8>)>)],
    objects: &[Vec<(u8, Vec<u8>)>],
) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(
        &((usize::from(doc.is_some()) + tables.len() + objects.len()) as u32).to_le_bytes(),
    );
    if let Some(doc) = doc {
        record(&mut out, KIND_DOCUMENT, doc);
    }
    for (kind, fields) in tables {
        record(&mut out, *kind, fields);
    }
    for o in objects {
        record(&mut out, KIND_OBJECT, o);
    }
    out
}

fn tables() -> Vec<(u8, Vec<(u8, Vec<u8>)>)> {
    vec![
        (KIND_LAYER, layer(L0, "Default")),
        (KIND_DIMSTYLE, dimstyle(S, "Default")),
        (KIND_PLUGIN, plugin(P, b"rdk")),
    ]
}

#[test]
fn dimstyle_and_plugin_records_are_digested_and_named() {
    let objects = [object(A, "a")];
    let live = full(Some(&document()), &tables(), &objects);
    let mut changed = tables();
    changed[1].1[3].1.push(b'!');
    assert_eq!(
        compare(&live, &full(Some(&document()), &changed, &objects))
            .unwrap()
            .unwrap(),
        format!("dimstyle {S} field archive differs")
    );
    let mut changed = tables();
    changed[2].1[1].1.push(b'!');
    assert_eq!(
        compare(&live, &full(Some(&document()), &changed, &objects))
            .unwrap()
            .unwrap(),
        format!("plugin data {P} field data differs")
    );
    assert_eq!(
        compare(&live, &full(Some(&document()), &tables()[..2], &objects))
            .unwrap()
            .unwrap(),
        "plugin data count differs: live 1 mirror 0"
    );
    assert_eq!(digests(&live).unwrap().len(), 5 * (1 + 36 + 32));
    let mut out_of_order = tables();
    out_of_order.swap(0, 1);
    assert!(parse(&full(Some(&document()), &out_of_order, &objects))
        .unwrap_err()
        .contains("out of stream order"));
}

fn ids(list: &[&str]) -> Vec<&'static str> {
    list.iter()
        .map(|id| [A, B, C, D].into_iter().find(|x| x == id).unwrap())
        .collect()
}

fn cache(objects: &[Vec<(u8, Vec<u8>)>]) -> Cache {
    let mut cache = Cache::default();
    cache
        .load(&full(Some(&document()), &tables(), objects))
        .unwrap();
    cache
}

#[test]
fn cache_publishes_incrementally_and_compares_only_the_changed_set() {
    let mut c = cache(&[object(A, "a"), object(B, "b"), object(C, "c")]);
    // B edited in place, C removed, D appended: only B and D are serialized.
    let mut b2 = object(B, "b");
    b2[6].1.push(1);
    let partial = full(None, &tables(), &[b2.clone(), object(D, "d")]);
    c.publish(&partial, &[C], &ids(&[A, B, D])).unwrap();
    assert_eq!(c.object_ids(), vec![A, B, D]);
    assert_eq!(c.compare(&partial, &ids(&[A, B, D]), None).unwrap(), None);
    // A live change to B that the mirror did not get is caught on B's record.
    let mut b3 = b2.clone();
    b3[4].1.push(2);
    assert_eq!(
        c.compare(&full(None, &tables(), &[b3]), &ids(&[A, B, D]), None)
            .unwrap()
            .unwrap(),
        format!("object {B} field user_strings differs")
    );
    // Order/membership is always checked in full (no serialization needed).
    assert_eq!(
        c.compare(&full(None, &tables(), &[]), &ids(&[A, D, B]), None)
            .unwrap()
            .unwrap(),
        format!("object membership/order differs at position 1: live {D} mirror {B}")
    );
    // Tables are always compared in full; the document only when supplied.
    let mut layers = tables();
    layers[0].1[1].1 = b"Renamed".to_vec();
    assert_eq!(
        c.compare(&full(None, &layers, &[]), &ids(&[A, B, D]), None)
            .unwrap()
            .unwrap(),
        format!("layer {L0} field name differs")
    );
    let mut doc = document();
    doc[0].1.push(9);
    assert_eq!(
        c.compare(&full(Some(&doc), &tables(), &[]), &ids(&[A, B, D]), None)
            .unwrap()
            .unwrap(),
        "document field settings differs"
    );
    assert_eq!(
        c.compare(&full(None, &tables(), &[]), &ids(&[A, B, D]), None)
            .unwrap(),
        None
    );
}

#[test]
fn cache_publish_refuses_inconsistent_order() {
    let mut c = cache(&[object(A, "a"), object(B, "b")]);
    let partial = full(None, &tables(), &[]);
    assert!(c.publish(&partial, &[], &ids(&[A])).is_err());
    assert!(c.publish(&partial, &[], &ids(&[A, C])).is_err());
    assert_eq!(
        c.object_ids(),
        vec![A, B],
        "a refused publication changes nothing"
    );
    assert!(c
        .publish(&full(Some(&document()), &tables(), &[]), &[], &ids(&[B, A]))
        .is_ok());
    assert_eq!(c.object_ids(), vec![B, A]);
}

fn witness(rows: &[(&str, &[u8], &[u8], &[u8])]) -> Vec<u8> {
    let mut out = b"NWOBS01\0".to_vec();
    out.extend_from_slice(&(rows.len() as u32).to_le_bytes());
    for (id, name, geometry, attributes) in rows {
        out.extend_from_slice(id.as_bytes());
        for blob in [*name, *geometry, *attributes] {
            out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
            out.extend_from_slice(blob);
        }
    }
    out
}

/// The witness taken at a publication proves every object without serializing the live
/// document -- and so catches a change that a publication MISSED (not in the changed set).
#[test]
fn witness_catches_a_missed_publication_without_serializing() {
    let c = cache(&[object(A, "a"), object(B, "b")]);
    let none = full(None, &tables(), &[]);
    let good = witness(&[
        (A, b"a", b"geometry-archive", b"attribute-archive"),
        (B, b"b", b"geometry-archive", b"attribute-archive"),
    ]);
    assert_eq!(c.compare(&none, &ids(&[A, B]), Some(&good)).unwrap(), None);
    let missed = witness(&[
        (A, b"a", b"geometry-archive", b"attribute-archive"),
        (B, b"b", b"geometry-archive MOVED", b"attribute-archive"),
    ]);
    assert_eq!(
        c.compare(&none, &ids(&[A, B]), None).unwrap(),
        None,
        "without a witness the miss is invisible"
    );
    assert_eq!(
        c.compare(&none, &ids(&[A, B]), Some(&missed))
            .unwrap()
            .unwrap(),
        format!("object {B} field geometry differs")
    );
    let renamed = witness(&[
        (A, b"a", b"geometry-archive", b"attribute-archive"),
        (B, b"x", b"geometry-archive", b"attribute-archive"),
    ]);
    assert_eq!(
        c.compare(&none, &ids(&[A, B]), Some(&renamed))
            .unwrap()
            .unwrap(),
        format!("object {B} field name differs")
    );
    let attrs = witness(&[
        (A, b"a", b"geometry-archive", b"attribute-archive!"),
        (B, b"b", b"geometry-archive", b"attribute-archive"),
    ]);
    assert_eq!(
        c.compare(&none, &ids(&[A, B]), Some(&attrs))
            .unwrap()
            .unwrap(),
        format!("object {A} field attributes differs")
    );
    let short = witness(&[(A, b"a", b"geometry-archive", b"attribute-archive")]);
    assert_eq!(
        c.compare(&none, &ids(&[A, B]), Some(&short))
            .unwrap()
            .unwrap(),
        "object count differs: live 1 mirror 2"
    );
    assert!(c
        .compare(&none, &ids(&[A, B]), Some(b"NWOBS01\0\x01"))
        .is_err());
}

#[test]
fn cache_c_abi_round_trip() {
    let objects = [object(A, "a"), object(B, "b")];
    let stream = full(Some(&document()), &tables(), &objects);
    let handle = nwm_cache_new();
    let mut out = NwmBuffer {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
    assert_eq!(
        unsafe { nwm_cache_load(handle, stream.as_ptr(), stream.len(), &mut out) },
        0
    );
    unsafe { nwm_free(out) };
    let order = [A, B].concat();
    let none = full(None, &tables(), &[]);
    let w = witness(&[
        (A, b"a", b"geometry-archive", b"attribute-archive"),
        (B, b"b", b"moved", b"attribute-archive"),
    ]);
    let mut out = NwmBuffer {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
    let code = unsafe {
        nwm_cache_compare(
            handle,
            none.as_ptr(),
            none.len(),
            order.as_ptr(),
            order.len(),
            w.as_ptr(),
            w.len(),
            &mut out,
        )
    };
    let report = unsafe { std::slice::from_raw_parts(out.ptr, out.len) }.to_vec();
    unsafe { nwm_free(out) };
    assert_eq!(
        (code, report),
        (1, format!("object {B} field geometry differs").into_bytes())
    );
    unsafe { nwm_cache_free(handle) };
}

// ------------------------------------------------- patched-host document snapshot (ABI v1)

fn snapshot_bytes(sections: &[(u32, &[u8])]) -> Vec<u8> {
    let mut out = b"NWDSNAP1".to_vec();
    for v in [1u32, 4, 80, sections.len() as u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for (tag, bytes) in sections {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        out.extend_from_slice(bytes);
    }
    out
}

const XML: &[u8] = b"<\0\0\0x\0\0\0>\0\0\0"; // three 4-byte wchar_t

#[test]
fn snapshot_index_admits_the_canonical_layout() {
    let bytes = snapshot_bytes(&[
        (1, b"props"),
        (2, b"settings"),
        (3, b"strings-a"),
        (3, b"strings-b"),
        (4, XML),
    ]);
    let sections = snapshot::index(&bytes, 4).unwrap();
    let tags: Vec<u32> = sections.iter().map(|s| s.tag).collect();
    assert_eq!(tags, [1, 2, 3, 3, 4]);
    let s = sections[1];
    assert_eq!(
        &bytes[s.offset as usize..(s.offset + s.len) as usize],
        b"settings"
    );
    // optional sections may be absent
    assert_eq!(
        snapshot::index(&snapshot_bytes(&[(1, b"p"), (2, b"s")]), 4)
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn snapshot_index_refuses_an_incomplete_snapshot_by_name() {
    let no_settings = snapshot_bytes(&[(1, b"props"), (3, b"strings")]);
    assert_eq!(
        snapshot::index(&no_settings, 4).unwrap_err(),
        "host snapshot refused: document strings section out of order"
    );
    let only_props = snapshot_bytes(&[(1, b"props")]);
    assert_eq!(
        snapshot::index(&only_props, 4).unwrap_err(),
        "host snapshot refused: no settings section"
    );
    let no_props = snapshot_bytes(&[(2, b"settings")]);
    assert_eq!(
        snapshot::index(&no_props, 4).unwrap_err(),
        "host snapshot refused: settings section out of order"
    );
    let twice = snapshot_bytes(&[(1, b"p"), (2, b"s"), (2, b"s")]);
    assert_eq!(
        snapshot::index(&twice, 4).unwrap_err(),
        "host snapshot refused: settings section out of order"
    );
    let two_xml = snapshot_bytes(&[(1, b"p"), (2, b"s"), (4, XML), (4, XML)]);
    assert_eq!(
        snapshot::index(&two_xml, 4).unwrap_err(),
        "host snapshot refused: RDK document XML section out of order"
    );
}

#[test]
fn snapshot_index_refuses_malformed_framing() {
    let good = snapshot_bytes(&[(1, b"p"), (2, b"s"), (4, XML)]);
    assert!(snapshot::index(&good, 4).is_ok());
    let mut bad = good.clone();
    bad[0] = b'X';
    assert_eq!(
        snapshot::index(&bad, 4).unwrap_err(),
        "host snapshot refused: not an NWDSNAP1 snapshot"
    );
    let mut bad = good.clone();
    bad[8] = 2;
    assert_eq!(
        snapshot::index(&bad, 4).unwrap_err(),
        "host snapshot refused: unsupported snapshot version 2"
    );
    assert_eq!(
        snapshot::index(&good, 2).unwrap_err(),
        "host snapshot refused: host wchar_t is 4 bytes, ours 2"
    );
    let mut bad = good.clone();
    bad[16] = 70;
    assert_eq!(
        snapshot::index(&bad, 4).unwrap_err(),
        "host snapshot refused: archive version 70, expected 80"
    );
    let mut bad = good.clone();
    bad.push(0);
    assert_eq!(
        snapshot::index(&bad, 4).unwrap_err(),
        "host snapshot refused: trailing bytes after the last section"
    );
    let bad = &good[..good.len() - 1];
    assert_eq!(
        snapshot::index(bad, 4).unwrap_err(),
        "host snapshot refused: truncated RDK document XML section"
    );
    let unknown = snapshot_bytes(&[(1, b"p"), (2, b"s"), (5, b"x")]);
    assert_eq!(
        snapshot::index(&unknown, 4).unwrap_err(),
        "host snapshot refused: unknown section tag 5"
    );
    let ragged = snapshot_bytes(&[(1, b"p"), (2, b"s"), (4, b"<\0\0")]);
    assert_eq!(
        snapshot::index(&ragged, 4).unwrap_err(),
        "host snapshot refused: RDK document XML is not whole characters"
    );
    let mut short = snapshot_bytes(&[(1, b"p"), (2, b"s")]);
    short[20] = 3; // claims a third section that is not there
    assert_eq!(
        snapshot::index(&short, 4).unwrap_err(),
        "host snapshot refused: truncated section header"
    );
}

#[test]
fn snapshot_index_c_abi() {
    let bytes = snapshot_bytes(&[(1, b"props"), (2, b"settings")]);
    let mut out = NwmBuffer {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
    assert_eq!(
        unsafe { nwm_snapshot_index(bytes.as_ptr(), bytes.len(), 4, &mut out) },
        0
    );
    let payload = unsafe { std::slice::from_raw_parts(out.ptr, out.len) }.to_vec();
    unsafe { nwm_free(out) };
    assert_eq!(
        payload,
        snapshot::encode(&snapshot::index(&bytes, 4).unwrap())
    );
    assert_eq!(payload.len(), 2 * 20);
    assert_eq!(
        u64::from_le_bytes(payload[24..32].try_into().unwrap()),
        24 + 12 + 5 + 12
    );
    let mut out = NwmBuffer {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
    assert_eq!(
        unsafe { nwm_snapshot_index(bytes.as_ptr(), bytes.len() - 1, 4, &mut out) },
        -1
    );
    let error = String::from_utf8(unsafe { std::slice::from_raw_parts(out.ptr, out.len) }.to_vec())
        .unwrap();
    unsafe { nwm_free(out) };
    assert_eq!(error, "host snapshot refused: truncated settings section");
}

// Runtime file reads keep copied mutation crates independent of the checkout layout.
#[test]
#[ignore = "requires explicit NARWHAL_MIRROR_SOURCE_ROOT for packaging/loader pin admission"]
fn snapshot_host_pin_matches_reviewed_packaging() {
    let root = std::path::PathBuf::from(std::env::var("NARWHAL_MIRROR_SOURCE_ROOT").unwrap());
    let pins =
        std::fs::read_to_string(root.join("packaging/linux-x86_64-snapshot-sdk.json")).unwrap();
    let loader = std::fs::read_to_string(root.join("narwhal3d/native_document_mirror.py")).unwrap();
    let host = pins
        .split("\"module_sha256\"")
        .nth(1)
        .unwrap()
        .split('"')
        .nth(1)
        .unwrap();
    assert_eq!(
        host,
        "6a6f8e6df1e62a1ff77275ba74b53a4113a55ed23e697404b8e1f29dbb1df98f"
    );
    assert!(
        loader.contains(&format!("_HOSTS = {{\"linux-x86_64\": \"{host}\"}}")),
        "mirror admission must pin the reviewed final SDK, not the old snapshot or stock"
    );
}

/// NWOBS02: a geometry archive past the record field limit reaches the witness as its
/// length and SHA-256 only; the mirror's record carries that field as the large-field tag
/// plus the same SHA-256, so the two compare exactly -- and one changed byte does not.
#[test]
fn a_digest_witness_field_compares_with_the_large_record_field() {
    use sha2::{Digest, Sha256};
    let big = vec![5u8; 16 * 1024 * 1024 + 1];
    let digest: [u8; 32] = Sha256::digest(&big).into();
    let mut carried = b"NWM-SHA256\0".to_vec();
    carried.extend_from_slice(&digest);
    let mut large = object(A, "a");
    large[6].1 = carried;
    let c = cache(&[large, object(B, "b")]);
    let none = full(None, &tables(), &[]);
    let v2 = |digest: [u8; 32], len: u64, kind: u8| {
        let mut out = b"NWOBS02\0".to_vec();
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(A.as_bytes());
        for blob in [&b"a"[..]] {
            out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
            out.extend_from_slice(blob);
        }
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.push(kind);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&digest);
        out.extend_from_slice(&17u32.to_le_bytes());
        out.extend_from_slice(b"attribute-archive");
        out.extend_from_slice(B.as_bytes());
        for blob in [&b"b"[..], b"geometry-archive", b"attribute-archive"] {
            out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
            out.extend_from_slice(blob);
        }
        out
    };
    let len = big.len() as u64;
    assert_eq!(
        c.compare(&none, &ids(&[A, B]), Some(&v2(digest, len, 1)))
            .unwrap(),
        None
    );
    let mut changed = big.clone();
    changed[1234] ^= 1;
    let other: [u8; 32] = Sha256::digest(&changed).into();
    assert_ne!(other, digest, "one changed byte changes the SHA-256");
    assert_eq!(
        c.compare(&none, &ids(&[A, B]), Some(&v2(other, len, 1)))
            .unwrap()
            .unwrap(),
        format!("object {A} field geometry differs")
    );
    assert!(
        c.compare(&none, &ids(&[A, B]), Some(&v2(digest, len, 2)))
            .is_err(),
        "unknown kind refused"
    );
    // The tag applies past the record field limit only: the same digest declared as a
    // short field is compared bare, and so differs from the tagged record field.
    assert_eq!(
        c.compare(&none, &ids(&[A, B]), Some(&v2(digest, 16, 1)))
            .unwrap()
            .unwrap(),
        format!("object {A} field geometry differs")
    );
    let mut legacy = v2(digest, len, 1);
    legacy[..8].copy_from_slice(b"NWOBS01\0");
    assert!(
        c.compare(&none, &ids(&[A, B]), Some(&legacy)).is_err(),
        "NWOBS01 has no digest field"
    );
}

/// NWOBS02 may digest a field that fits the record limit (the batch's exact budget was
/// spent): its SHA-256 is then the record field digest itself.
#[test]
fn a_digested_small_witness_field_compares_bare() {
    use sha2::{Digest, Sha256};
    let c = cache(&[object(A, "a")]);
    let none = full(None, &tables(), &[]);
    let row = |g: [u8; 32]| {
        let mut out = b"NWOBS02\0".to_vec();
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(A.as_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.push(b'a');
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.push(1);
        out.extend_from_slice(&16u64.to_le_bytes());
        out.extend_from_slice(&g);
        out.extend_from_slice(&17u32.to_le_bytes());
        out.extend_from_slice(b"attribute-archive");
        out
    };
    let good: [u8; 32] = Sha256::digest(b"geometry-archive").into();
    assert_eq!(
        c.compare(&none, &ids(&[A]), Some(&row(good))).unwrap(),
        None
    );
    let bad: [u8; 32] = Sha256::digest(b"geometry-archivE").into();
    assert_eq!(
        c.compare(&none, &ids(&[A]), Some(&row(bad)))
            .unwrap()
            .unwrap(),
        format!("object {A} field geometry differs")
    );
}
