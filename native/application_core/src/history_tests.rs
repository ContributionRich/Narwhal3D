//! White-box admission/overflow proofs supplement the public ABI state-machine tests.
use super::*;
use serde_json::{Value, json};
fn run(r: &mut Registry, v: Value) -> Value {
    let req = serde_json::from_value(v).unwrap();
    serde_json::to_value(r.execute(req).unwrap()).unwrap()
}
fn reject(r: &mut Registry, v: Value, expected: &str) {
    let request = serde_json::from_value(v).unwrap();
    assert!(matches!(r.execute(request), Err(code) if code == expected));
}
fn create(r: &mut Registry) -> u64 {
    run(r, json!({"op":"create","limit":100000}))["result"]["history"]
        .as_u64()
        .unwrap()
}
fn begin(r: &mut Registry, h: u64) -> u64 {
    run(r, json!({"op":"begin","history":h,"name":"x"}))["info"]["open_record"]
        .as_u64()
        .unwrap()
}
fn payload(r: &mut Registry, h: u64) -> u64 {
    run(r, json!({"op":"register_payload","history":h}))["result"]["payload"]
        .as_u64()
        .unwrap()
}
fn info(r: &mut Registry, h: u64) -> Value {
    run(r, json!({"op":"info","history":h}))
}

#[test]
fn history_admission_checks_are_transactional() {
    let mut r = Registry::default();
    let h = create(&mut r);
    let initial = info(&mut r, h);
    let next = r.next_id;
    r.budget.records = MAX_RECORDS;
    reject(
        &mut r,
        json!({"op":"begin","history":h,"name":"x"}),
        "record_limit",
    );
    assert_eq!(info(&mut r, h), initial);
    assert_eq!(r.next_id, next);
    r.budget.records = 0;
    r.budget.names = MAX_NAME_BYTES;
    reject(
        &mut r,
        json!({"op":"begin","history":h,"name":"x"}),
        "name_storage_limit",
    );
    assert_eq!(info(&mut r, h), initial);
    assert_eq!(r.next_id, next);
    r.budget.names = 0;
    r.budget.payloads = MAX_PAYLOADS;
    reject(
        &mut r,
        json!({"op":"register_payload","history":h}),
        "payload_limit",
    );
    assert_eq!(info(&mut r, h), initial);
    assert_eq!(r.next_id, next);
    r.budget.payloads = 0;
    let id = begin(&mut r, h);
    let opened = info(&mut r, h);
    r.budget.leases = MAX_LEASES;
    reject(
        &mut r,
        json!({"op":"retain_record","history":h,"record":id}),
        "lease_limit",
    );
    assert_eq!(r.histories[&h].records[&id].leases, 0);
    assert_eq!(info(&mut r, h), opened);
    r.budget.leases = 0;
    r.budget.names = MAX_NAME_BYTES;
    reject(
        &mut r,
        json!({"op":"set_name","history":h,"record":id,"name":"longer"}),
        "name_storage_limit",
    );
    assert_eq!(r.histories[&h].records[&id].name, "x");
    assert_eq!(info(&mut r, h), opened);
    // Equal-byte replacement at the boundary remains legal.
    run(
        &mut r,
        json!({"op":"set_name","history":h,"record":id,"name":"y"}),
    );
    assert_eq!(r.budget.names, MAX_NAME_BYTES);
}

#[test]
fn history_ids_serials_depth_generation_exhaust_without_partial_mutation() {
    let mut r = Registry {
        next_id: u64::MAX - 1,
        ..Registry::default()
    };
    reject(&mut r, json!({"op":"create","limit":1}), "id_exhausted");
    assert_eq!(r.next_id, u64::MAX - 1);
    assert!(r.histories.is_empty());
    let mut r = Registry::default();
    let h = create(&mut r);
    r.next_id = u64::MAX;
    let old = info(&mut r, h);
    reject(
        &mut r,
        json!({"op":"begin","history":h,"name":"x"}),
        "id_exhausted",
    );
    reject(
        &mut r,
        json!({"op":"register_payload","history":h}),
        "id_exhausted",
    );
    assert_eq!(info(&mut r, h), old);
    let mut r = Registry::default();
    let h = create(&mut r);
    r.histories.get_mut(&h).unwrap().next_serial = u64::MAX;
    let old = info(&mut r, h);
    let next = r.next_id;
    reject(
        &mut r,
        json!({"op":"begin","history":h,"name":"x"}),
        "serial_exhausted",
    );
    assert_eq!(info(&mut r, h), old);
    assert_eq!(r.next_id, next);
    r.histories.get_mut(&h).unwrap().next_serial = 1;
    let id = begin(&mut r, h);
    let p = payload(&mut r, h);
    r.histories.get_mut(&h).unwrap().depth = u64::MAX;
    let old = info(&mut r, h);
    reject(
        &mut r,
        json!({"op":"begin","history":h,"name":"nested"}),
        "depth_exhausted",
    );
    assert_eq!(info(&mut r, h), old);
    r.histories.get_mut(&h).unwrap().depth = 1;
    r.histories.get_mut(&h).unwrap().generation = u64::MAX;
    let old = info(&mut r, h);
    for req in [
        json!({"op":"capture","history":h,"payload":p}),
        json!({"op":"end","history":h}),
        json!({"op":"abandon","history":h}),
        json!({"op":"enable","history":h,"value":false}),
        json!({"op":"set_name","history":h,"record":id,"name":"new"}),
        json!({"op":"set_before","history":h,"record":id,"payload":p}),
        json!({"op":"clear","history":h}),
    ] {
        reject(&mut r, req, "generation_exhausted");
        assert_eq!(info(&mut r, h), old);
    }
    r.histories.get_mut(&h).unwrap().generation = 1;
    run(&mut r, json!({"op":"capture","history":h,"payload":p}));
    r.next_id = u64::MAX;
    let old = info(&mut r, h);
    reject(&mut r, json!({"op":"end","history":h}), "id_exhausted");
    assert_eq!(info(&mut r, h), old);
    r.histories.get_mut(&h).unwrap().uncertain = true;
    let old = info(&mut r, h);
    reject(&mut r, json!({"op":"clear","history":h}), "id_exhausted");
    assert_eq!(info(&mut r, h), old);
}

#[test]
fn history_navigation_reserves_completion_generation() {
    let mut r = Registry::default();
    let h = create(&mut r);
    begin(&mut r, h);
    let p = payload(&mut r, h);
    run(&mut r, json!({"op":"capture","history":h,"payload":p}));
    run(&mut r, json!({"op":"end","history":h}));
    r.histories.get_mut(&h).unwrap().generation = u64::MAX - 1;
    let old = info(&mut r, h);
    let next = r.next_id;
    reject(
        &mut r,
        json!({"op":"prepare_nav","history":h,"direction":"undo","current":p}),
        "generation_exhausted",
    );
    assert_eq!(info(&mut r, h), old);
    assert_eq!(r.next_id, next);
    assert_eq!(r.histories[&h].payloads[&p], 1);
    r.histories.get_mut(&h).unwrap().generation = u64::MAX - 2;
    let n = run(
        &mut r,
        json!({"op":"prepare_nav","history":h,"direction":"undo","current":p}),
    );
    assert_eq!(r.histories[&h].payloads[&p], 2);
    run(
        &mut r,
        json!({"op":"commit_nav","history":h,"ticket":n["result"]["ticket"]}),
    );
    assert_eq!(r.histories[&h].generation, u64::MAX);
    assert_eq!(r.histories[&h].payloads[&p], 2);
    assert_eq!(r.histories[&h].redo.len(), 1);
}

#[test]
fn history_global_admission_and_close_release_all_charges() {
    let mut r = Registry::default();
    let mut histories = Vec::new();
    for _ in 0..MAX_HISTORIES {
        histories.push(create(&mut r));
    }
    let next = r.next_id;
    reject(&mut r, json!({"op":"create","limit":1}), "history_limit");
    assert_eq!(r.next_id, next);
    let h = histories[0];
    let id = begin(&mut r, h);
    let p = payload(&mut r, h);
    run(&mut r, json!({"op":"capture","history":h,"payload":p}));
    run(
        &mut r,
        json!({"op":"retain_record","history":h,"record":id}),
    );
    run(
        &mut r,
        json!({"op":"set_after","history":h,"record":id,"payload":p}),
    );
    run(&mut r, json!({"op":"end","history":h}));
    run(
        &mut r,
        json!({"op":"prepare_nav","history":h,"direction":"undo","current":p}),
    );
    assert_eq!(r.histories[&h].payloads[&p], 3);
    run(&mut r, json!({"op":"close","history":h}));
    assert_eq!(
        (
            r.budget.records,
            r.budget.names,
            r.budget.payloads,
            r.budget.leases
        ),
        (0, 0, 0, 0)
    );
    assert!(create(&mut r) > next);
}

#[test]
fn history_refcounts_match_fields_and_pending_without_snapshot_copy() {
    let mut r = Registry::default();
    let h = create(&mut r);
    let p = payload(&mut r, h);
    let id = begin(&mut r, h);
    run(&mut r, json!({"op":"capture","history":h,"payload":p}));
    run(
        &mut r,
        json!({"op":"set_after","history":h,"record":id,"payload":p}),
    );
    run(
        &mut r,
        json!({"op":"retain_record","history":h,"record":id}),
    );
    run(&mut r, json!({"op":"end","history":h}));
    let name_ptr = r.histories[&h].records[&id].name.as_ptr();
    let n = run(
        &mut r,
        json!({"op":"prepare_nav","history":h,"direction":"undo","current":p}),
    );
    assert_eq!(r.histories[&h].payloads[&p], 3);
    run(
        &mut r,
        json!({"op":"abort_nav","history":h,"ticket":n["result"]["ticket"],"unknown":false}),
    );
    assert_eq!(r.histories[&h].payloads[&p], 2);
    assert_eq!(r.histories[&h].records[&id].name.as_ptr(), name_ptr);
    run(&mut r, json!({"op":"clear","history":h}));
    assert_eq!(r.histories[&h].payloads[&p], 2);
    run(
        &mut r,
        json!({"op":"release_record","history":h,"record":id}),
    );
    assert_eq!(r.histories[&h].payloads[&p], 0);
    assert_eq!(r.histories[&h].garbage.len(), 1);
    run(
        &mut r,
        json!({"op":"ack_garbage","history":h,"payloads":[p]}),
    );
    assert_eq!(
        (
            r.budget.records,
            r.budget.names,
            r.budget.payloads,
            r.budget.leases
        ),
        (0, 0, 0, 0)
    );
}

// ------------------------------------------------ A1: history-owned exact masters
mod masters {
    use super::*;
    use crate::master_store::{self as ms, with_store};

    fn bytes_of(object: &[u8; 16]) -> Vec<u8> {
        with_store(|s| {
            let (key, generation) = s.object_master(object)?;
            s.read(key.as_bytes(), 0, generation)
        })
        .unwrap()
    }
    /// The history takes `payload`'s capture itself, of the live store now.
    fn take(r: &mut Registry, h: u64, payload: u64) {
        run(
            r,
            json!({"op":"take_masters","history":h,"payload":payload}),
        );
    }
    fn owned_or_none(r: &mut Registry, h: u64, payload: u64) -> Option<u64> {
        run(
            r,
            json!({"op":"payload_masters","history":h,"payload":payload}),
        )["result"]["masters"]
            .as_u64()
    }
    fn owned(r: &mut Registry, h: u64, payload: u64) -> u64 {
        owned_or_none(r, h, payload).unwrap()
    }
    /// Undo/Redo one step: snapshot the present into a fresh payload the history owns,
    /// then restore `object` from the TARGET payload's history-owned capture.
    fn navigate(r: &mut Registry, h: u64, side: &str, object: &[u8; 16]) {
        let current = payload(r, h);
        take(r, h, current);
        let p = run(
            r,
            json!({"op":"prepare_nav","history":h,"direction":side,"current":current}),
        );
        let target = p["result"]["target"].as_u64().unwrap();
        let capture = owned(r, h, target);
        with_store(|s| s.restore_objects(capture, object)).unwrap();
        let ticket = p["result"]["ticket"].as_u64().unwrap();
        run(r, json!({"op":"commit_nav","history":h,"ticket":ticket}));
    }

    /// Create (box master) -> Move (new exact master, old one dropped) -> Undo -> Redo
    /// -> Undo: the object resolves to the exact bytes of each state, byte for byte,
    /// even though the live store no longer holds the undone key.
    #[test]
    fn undo_redo_restores_exact_masters_from_history_owned_captures() {
        let _serial = ms::BINDINGS_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let object = *b"a1-history-obj-1";
        let (box_key, moved_key) = (b"m-a1h-box".as_slice(), b"m-a1h-moved".as_slice());
        let (box_bytes, moved_bytes) = (b"BinTools box @0".to_vec(), b"BinTools box @dx".to_vec());
        let mut r = Registry::default();
        let h = create(&mut r);
        let g = with_store(|s| s.put(box_key, &box_bytes, b"TopoDS_Solid"))
            .unwrap()
            .0;
        with_store(|s| s.bind_object(&object, box_key, g)).unwrap();
        // Move: one Undo record; before-capture owned by history.
        begin(&mut r, h);
        let before = payload(&mut r, h);
        take(&mut r, h, before);
        let s0 = owned(&mut r, h, before);
        run(&mut r, json!({"op":"capture","history":h,"payload":before}));
        let g2 = with_store(|s| s.put(moved_key, &moved_bytes, b"TopoDS_Solid"))
            .unwrap()
            .0;
        with_store(|s| s.bind_object(&object, moved_key, g2)).unwrap();
        with_store(|s| s.drop_key(box_key, g)).unwrap(); // collected: only history has it
        run(&mut r, json!({"op":"end","history":h}));
        assert_eq!(bytes_of(&object), moved_bytes);
        navigate(&mut r, h, "undo", &object);
        assert_eq!(
            bytes_of(&object),
            box_bytes,
            "Undo restores the exact box master"
        );
        navigate(&mut r, h, "redo", &object);
        assert_eq!(
            bytes_of(&object),
            moved_bytes,
            "Redo restores the exact moved master"
        );
        navigate(&mut r, h, "undo", &object);
        assert_eq!(bytes_of(&object), box_bytes);
        // Ownership: one capture per payload, never taken twice.
        reject(
            &mut r,
            json!({"op":"take_masters","history":h,"payload":before}),
            "masters_attached",
        );
        let spare = payload(&mut r, h);
        // Only an OPEN command-rollback scope may be adopted, never a history capture.
        reject(
            &mut r,
            json!({"op":"take_masters","history":h,"payload":spare,"rollback":s0}),
            "masters_not_rollback",
        );
        reject(
            &mut r,
            json!({"op":"take_masters","history":h,"payload":spare,"rollback":u64::MAX}),
            "masters_rollback_closed",
        );
        let token = with_store(|s| s.rollback_take()).unwrap();
        assert_eq!(with_store(|s| s.rollback_release(token)), Ok(1));
        reject(
            &mut r,
            json!({"op":"take_masters","history":h,"payload":spare,"rollback":token}),
            "masters_rollback_closed",
        );
        assert_eq!(
            owned_or_none(&mut r, h, spare),
            None,
            "a refusal attaches nothing"
        );
        run(
            &mut r,
            json!({"op":"drop_payload","history":h,"payload":spare}),
        );
        // Retiring the records releases every capture they owned, natively.
        let all: Vec<u64> = r.histories[&h].masters.values().copied().collect();
        assert!(all.contains(&s0) && all.len() == 4);
        run(&mut r, json!({"op":"clear","history":h}));
        let garbage =
            run(&mut r, json!({"op":"garbage","history":h,"limit":128}))["result"]["payloads"]
                .clone();
        run(
            &mut r,
            json!({"op":"ack_garbage","history":h,"payloads":garbage}),
        );
        assert!(
            all.iter().all(|s| !ms::snapshot_exists(*s)),
            "retired payloads release their masters"
        );
        // A dropped payload and a closed history release too.
        let p = payload(&mut r, h);
        take(&mut r, h, p);
        let s = owned(&mut r, h, p);
        run(&mut r, json!({"op":"drop_payload","history":h,"payload":p}));
        assert!(!ms::snapshot_exists(s));
        let p = payload(&mut r, h);
        take(&mut r, h, p);
        let s = owned(&mut r, h, p);
        run(&mut r, json!({"op":"close","history":h}));
        assert!(!ms::snapshot_exists(s));
    }

    /// Step 1: the HISTORY drives the restore. Move -> Undo -> Redo, each restore taken
    /// by payload id from the capture that payload owns (binary key and object lists),
    /// never by a capture handle the host names.
    #[test]
    fn history_restore_masters_reinstates_keys_and_bindings_by_payload() {
        let _serial = ms::BINDINGS_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let object = *b"a1-history-obj-2";
        let (k0, k1) = (b"m-a1r-box".as_slice(), b"m-a1r-moved".as_slice());
        let (b0, b1) = (b"BinTools r box".to_vec(), b"BinTools r moved".to_vec());
        let mut r = Registry::default();
        let h = create(&mut r);
        let g0 = with_store(|s| s.put(k0, &b0, b"TopoDS_Solid")).unwrap().0;
        with_store(|s| s.bind_object(&object, k0, g0)).unwrap();
        begin(&mut r, h);
        let before = payload(&mut r, h);
        take(&mut r, h, before);
        run(&mut r, json!({"op":"capture","history":h,"payload":before}));
        let g1 = with_store(|s| s.put(k1, &b1, b"TopoDS_Solid")).unwrap().0;
        with_store(|s| s.bind_object(&object, k1, g1)).unwrap();
        with_store(|s| s.drop_key(k0, g0)).unwrap();
        run(&mut r, json!({"op":"end","history":h}));
        let step = |r: &mut Registry, side: &str, key: &[u8]| -> (u64, u64) {
            let current = payload(r, h);
            take(r, h, current);
            let p = run(
                r,
                json!({"op":"prepare_nav","history":h,"direction":side,"current":current}),
            );
            let target = p["result"]["target"].as_u64().unwrap();
            let counts = r.restore_masters(h, target, key, &object).unwrap();
            let ticket = p["result"]["ticket"].as_u64().unwrap();
            run(r, json!({"op":"commit_nav","history":h,"ticket":ticket}));
            counts
        };
        assert_eq!(
            step(&mut r, "undo", k0),
            (1, 1),
            "box entry and binding return"
        );
        assert_eq!(bytes_of(&object), b0, "Undo: exact box bytes");
        assert_eq!(
            step(&mut r, "redo", k1),
            (0, 1),
            "moved entry is still live"
        );
        assert_eq!(bytes_of(&object), b1, "Redo: exact moved bytes");
        // Empty lists change nothing; refusals are named, never a silent no-op.
        assert_eq!(r.restore_masters(h, before, b"", b""), Ok((0, 0)));
        assert_eq!(
            r.restore_masters(u64::MAX, before, b"", b""),
            Err(HISTORY_UNKNOWN)
        );
        assert_eq!(
            r.restore_masters(h, u64::MAX, b"", b""),
            Err(PAYLOAD_UNKNOWN)
        );
        let bare = payload(&mut r, h);
        assert_eq!(r.restore_masters(h, bare, b"", b""), Err(NO_MASTERS));
        assert_eq!(
            r.restore_masters(h, before, b"", b"short"),
            Err(ms::INVALID),
            "a ragged object list is refused whole"
        );
        assert_eq!(bytes_of(&object), b1, "a refused restore changed nothing");
        run(&mut r, json!({"op":"close","history":h}));
    }

    /// Step 2: a baseline taken BEFORE a command and assigned as `record.before`
    /// AFTER it carries the state of its rollback scope, not the state at record time.
    #[test]
    fn a_late_baseline_adopts_its_rollback_scope_state_not_the_present() {
        let _serial = ms::BINDINGS_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let object = *b"a1-history-obj-3";
        let (k0, k1) = (b"m-a1b-box".as_slice(), b"m-a1b-moved".as_slice());
        let (b0, b1) = (b"BinTools b box".to_vec(), b"BinTools b moved".to_vec());
        let mut r = Registry::default();
        let h = create(&mut r);
        let g0 = with_store(|s| s.put(k0, &b0, b"TopoDS_Solid")).unwrap().0;
        with_store(|s| s.bind_object(&object, k0, g0)).unwrap();
        let scope = with_store(|s| s.rollback_take()).unwrap();
        // The command changes the master and the binding, then fails.
        let g1 = with_store(|s| s.put(k1, &b1, b"TopoDS_Solid")).unwrap().0;
        with_store(|s| s.bind_object(&object, k1, g1)).unwrap();
        with_store(|s| s.drop_key(k0, g0)).unwrap();
        begin(&mut r, h);
        let before = payload(&mut r, h);
        run(
            &mut r,
            json!({"op":"take_masters","history":h,"payload":before,"rollback":scope}),
        );
        run(&mut r, json!({"op":"capture","history":h,"payload":before}));
        // The scope stays its command's: closing it frees only the scope's capture.
        assert_eq!(with_store(|s| s.rollback_release(scope)), Ok(1));
        run(&mut r, json!({"op":"end","history":h}));
        assert_eq!(bytes_of(&object), b1);
        let current = payload(&mut r, h);
        take(&mut r, h, current);
        let p = run(
            &mut r,
            json!({"op":"prepare_nav","history":h,"direction":"undo","current":current}),
        );
        let target = p["result"]["target"].as_u64().unwrap();
        assert_eq!(target, before);
        assert_eq!(r.restore_masters(h, target, k0, &object), Ok((1, 1)));
        assert_eq!(
            bytes_of(&object),
            b0,
            "Undo restores the BASELINE's exact master"
        );
        run(&mut r, json!({"op":"close","history":h}));
    }
}
