use super::*;
use serde_json::{Value, json};

fn call(registry: &mut Registry, request: Value) -> Result<Value> {
    registry.execute(serde_json::from_value(request).unwrap())
}
fn row(n: u64) -> Value {
    json!({"id":format!("00000000-0000-0000-0000-{n:012x}"),"name":"same","display":null,"payload":n})
}
fn create(r: &mut Registry, rows: Vec<Value>) -> u64 {
    call(r, json!({"op":"create","rows":rows})).unwrap()["owner"]
        .as_u64()
        .unwrap()
}
fn info(r: &mut Registry, owner: u64) -> Value {
    call(r, json!({"op":"info","owner":owner})).unwrap()
}
fn prepare(r: &mut Registry, owner: u64, revision: u64, rows: Vec<Value>) -> u64 {
    call(
        r,
        json!({"op":"prepare","owner":owner,"revision":revision,"rows":rows,"rebuild":false}),
    )
    .unwrap()["ticket"]
        .as_u64()
        .unwrap()
}
fn apply(r: &mut Registry, owner: u64, ticket: u64) -> Value {
    call(r, json!({"op":"begin_apply","owner":owner,"ticket":ticket})).unwrap();
    call(r, json!({"op":"commit","owner":owner,"ticket":ticket})).unwrap()
}

fn witness(n: u64, geometry: &[u8]) -> Vec<u8> {
    let mut bytes = b"NWOBS01\0".to_vec();
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(row(n)["id"].as_str().unwrap().as_bytes());
    for field in [b"same".as_slice(), geometry, b"attributes"] {
        bytes.extend_from_slice(&(field.len() as u32).to_le_bytes());
        bytes.extend_from_slice(field);
    }
    bytes
}
fn observed(r: &mut Registry, request: Value, bytes: &[u8]) -> Result<Value> {
    r.observe(serde_json::from_value(request).unwrap(), bytes)
}
fn prepare_observed(
    r: &mut Registry,
    owner: u64,
    revision: u64,
    row: Value,
    data: &[u8],
) -> Result<u64> {
    Ok(observed(
        r,
        json!({"op":"prepare","owner":owner,"revision":revision,"rows":[row],"rebuild":false}),
        data,
    )?["ticket"]
        .as_u64()
        .unwrap())
}
fn commit_observed(r: &mut Registry, owner: u64, ticket: u64, data: &[u8]) -> Result<Value> {
    call(r, json!({"op":"begin_apply","owner":owner,"ticket":ticket}))?;
    observed(
        r,
        json!({"op":"commit","owner":owner,"ticket":ticket}),
        data,
    )
}

fn live_owner(r: &mut Registry) -> u64 {
    let owner = create(r, vec![]);
    call(r, json!({"op":"track","owner":owner})).unwrap();
    owner
}
fn capture_live(r: &mut Registry, owner: u64, data: &[u8], rebuild: bool) -> (u64, Value) {
    let revision = info(r, owner)["revision"].as_u64().unwrap();
    let ticket = observed(
        r,
        json!({"op":"capture","owner":owner,"revision":revision,"rebuild":rebuild}),
        data,
    )
    .unwrap()["ticket"]
        .as_u64()
        .unwrap();
    let rows = call(
        r,
        json!({"op":"ticket_rows","owner":owner,"ticket":ticket,"offset":0,"limit":1024}),
    )
    .unwrap()["rows"]
        .clone();
    (ticket, rows)
}

#[test]
fn live_restore_diff_uses_payload_identity() {
    let mut r = Registry::default();
    let owner = live_owner(&mut r);
    let before = witness(1, b"before");
    let after = witness(1, b"after");
    let (ticket, _) = capture_live(&mut r, owner, &before, false);
    commit_observed(&mut r, owner, ticket, &before).unwrap();
    let saved = call(&mut r, json!({"op":"snapshot","owner":owner})).unwrap()["snapshot"].clone();
    call(
        &mut r,
        json!({"op":"mark","owner":owner,"ids":[row(1)["id"]],"moved":false}),
    )
    .unwrap();
    let (ticket, _) = capture_live(&mut r, owner, &after, false);
    commit_observed(&mut r, owner, ticket, &after).unwrap();
    let revision = info(&mut r, owner)["revision"].clone();
    let ticket = call(
        &mut r,
        json!({"op":"prepare_restore","owner":owner,"revision":revision,"snapshot":saved}),
    )
    .unwrap()["ticket"]
        .clone();
    let diff = call(
        &mut r,
        json!({"op":"ticket_diff","owner":owner,"ticket":ticket}),
    )
    .unwrap();
    assert_eq!(diff["removed"].as_array().unwrap().len(), 1);
    assert_eq!(diff["removed"][0]["id"], row(1)["id"]);
    assert_eq!(diff["added"], json!([row(1)["id"]]));
}

#[test]
fn live_order_only_bypass_refuses_and_sparse_restore_requires_normalization() {
    fn two(reverse: bool) -> Vec<u8> {
        let mut data = b"NWOBS01\0".to_vec();
        data.extend_from_slice(&2u32.to_le_bytes());
        for id in if reverse { [2, 1] } else { [1, 2] } {
            data.extend_from_slice(&witness(id, b"shape")[12..]);
        }
        data
    }
    let mut r = Registry::default();
    let owner = live_owner(&mut r);
    let original = two(false);
    let reordered = two(true);
    let (ticket, _) = capture_live(&mut r, owner, &original, false);
    commit_observed(&mut r, owner, ticket, &original).unwrap();
    let saved = call(&mut r, json!({"op":"snapshot","owner":owner})).unwrap()["snapshot"].clone();
    let revision = info(&mut r, owner)["revision"].clone();
    assert_eq!(
        observed(
            &mut r,
            json!({"op":"capture","owner":owner,"revision":revision,"rebuild":false}),
            &reordered
        ),
        Err("unmediated_object_index_write")
    );
    let (ticket, _) = capture_live(&mut r, owner, &reordered, true);
    commit_observed(&mut r, owner, ticket, &reordered).unwrap();
    let revision = info(&mut r, owner)["revision"].clone();
    let ticket = call(
        &mut r,
        json!({"op":"prepare_restore","owner":owner,"revision":revision,"snapshot":saved}),
    )
    .unwrap()["ticket"]
        .as_u64()
        .unwrap();
    assert_eq!(
        call(
            &mut r,
            json!({"op":"ticket_diff","owner":owner,"ticket":ticket})
        )
        .unwrap(),
        json!({"removed":[],"added":[]})
    );
    commit_observed(&mut r, owner, ticket, &reordered).unwrap();
    assert_eq!(
        call(&mut r, json!({"op":"order_pending","owner":owner})).unwrap()["pending"],
        true
    );
    assert_eq!(
        call(&mut r, json!({"op":"normalize_plan","owner":owner})).unwrap()["ids"],
        json!([row(1)["id"], row(2)["id"]])
    );
    let (ticket, _) = capture_live(&mut r, owner, &original, false);
    commit_observed(&mut r, owner, ticket, &original).unwrap();
    assert_eq!(
        call(&mut r, json!({"op":"order_pending","owner":owner})).unwrap()["pending"],
        false
    );
    assert_eq!(
        call(&mut r, json!({"op":"normalize_plan","owner":owner})).unwrap()["ids"],
        json!([])
    );
}

#[test]
fn live_snapshots_share_unchanged_object_witness_storage() {
    fn batch(first: u8) -> Vec<u8> {
        let mut data = b"NWOBS01\0".to_vec();
        data.extend_from_slice(&64u32.to_le_bytes());
        for n in 1..=64 {
            let geometry = vec![if n == 1 { first } else { 0 }; 64 * 1024];
            data.extend_from_slice(&witness(n, &geometry)[12..]);
        }
        data
    }
    let mut r = Registry::default();
    let owner = live_owner(&mut r);
    let initial = batch(0);
    let (ticket, _) = capture_live(&mut r, owner, &initial, false);
    commit_observed(&mut r, owner, ticket, &initial).unwrap();
    call(&mut r, json!({"op":"snapshot","owner":owner})).unwrap();
    let base = r.retained.load(Ordering::Relaxed);
    for _ in 0..10 {
        let (ticket, _) = capture_live(&mut r, owner, &initial, false);
        commit_observed(&mut r, owner, ticket, &initial).unwrap();
        call(&mut r, json!({"op":"snapshot","owner":owner})).unwrap();
    }
    assert_eq!(
        r.retained.load(Ordering::Relaxed),
        base,
        "unchanged snapshots retain the same state"
    );
    for n in 1..=20 {
        call(
            &mut r,
            json!({"op":"mark","owner":owner,"ids":[row(1)["id"]],"moved":false}),
        )
        .unwrap();
        let data = batch(n);
        let (ticket, _) = capture_live(&mut r, owner, &data, false);
        commit_observed(&mut r, owner, ticket, &data).unwrap();
        call(&mut r, json!({"op":"snapshot","owner":owner})).unwrap();
    }
    assert!(
        r.retained.load(Ordering::Relaxed) - base < 4 * 1024 * 1024,
        "assertion failed: twenty one-object edits must not retain twenty complete observation batches"
    );
    call(&mut r, json!({"op":"close","owner":owner})).unwrap();
    assert_eq!(r.retained.load(Ordering::Relaxed), 0);
}

fn large_batch(
    objects: u64,
    size: usize,
    edit: impl Fn(u64, &mut Vec<u8>, &mut Vec<u8>),
) -> Vec<u8> {
    let mut data = b"NWOBS01\0".to_vec();
    data.extend_from_slice(&(objects as u32).to_le_bytes());
    for n in 1..=objects {
        let mut geometry = vec![(n % 251) as u8; size];
        let mut attributes = b"attributes".to_vec();
        edit(n, &mut geometry, &mut attributes);
        data.extend_from_slice(row(n)["id"].as_str().unwrap().as_bytes());
        for field in [b"same".as_slice(), &geometry, &attributes] {
            data.extend_from_slice(&(field.len() as u32).to_le_bytes());
            data.extend_from_slice(field);
        }
    }
    data
}

#[test]
fn live_capture_of_a_document_larger_than_the_state_bound_keeps_undo_exact() {
    // Synthetic archives exceed MAX_STATE without exceeding the observation bounds.
    // Charging every input archive byte as retained state would refuse the capture.
    let size = 1024 * 1024;
    let objects = 72;
    let base = large_batch(objects, size, |_, _, _| {});
    assert!(
        base.len() > MAX_STATE,
        "the input must exceed the per-state bound"
    );
    let mut r = Registry::default();
    let owner = live_owner(&mut r);
    let revision = info(&mut r, owner)["revision"].as_u64().unwrap();
    let captured = observed(
        &mut r,
        json!({"op":"capture","owner":owner,"revision":revision,"rebuild":false}),
        &base,
    );
    assert!(
        captured.is_ok(),
        "assertion: large document capture refused: {captured:?}"
    );
    let ticket = captured.unwrap()["ticket"].as_u64().unwrap();
    let first = call(
        &mut r,
        json!({"op":"ticket_rows","owner":owner,"ticket":ticket,"offset":0,"limit":1024}),
    )
    .unwrap()["rows"]
        .clone();
    commit_observed(&mut r, owner, ticket, &base).unwrap();
    assert_eq!(first.as_array().unwrap().len(), objects as usize);
    let snapshot = call(&mut r, json!({"op":"snapshot","owner":owner})).unwrap();
    assert!(
        r.retained.load(Ordering::Relaxed) < 1024 * 1024,
        "the witness must not retain the document's archive bytes"
    );
    // The LAST byte of one large archive changes, announced: a fresh payload for it only.
    let last = large_batch(objects, size, |n, g, _| {
        if n == 40 {
            *g.last_mut().unwrap() ^= 1;
        }
    });
    call(
        &mut r,
        json!({"op":"mark","owner":owner,"ids":[row(40)["id"]],"moved":false}),
    )
    .unwrap();
    let (ticket, edited) = capture_live(&mut r, owner, &last, false);
    let changed: Vec<_> = (0..objects as usize)
        .filter(|i| first[*i]["payload"] != edited[*i]["payload"])
        .collect();
    assert_eq!(
        changed,
        vec![39],
        "exactly the edited object needs a new payload"
    );
    // Confirmation still compares every byte: the pre-edit host state cannot commit.
    call(
        &mut r,
        json!({"op":"begin_apply","owner":owner,"ticket":ticket}),
    )
    .unwrap();
    assert!(
        observed(
            &mut r,
            json!({"op":"commit","owner":owner,"ticket":ticket}),
            &base
        )
        .is_err()
    );
    assert_eq!(info(&mut r, owner)["authoritative"], false);
    let (ticket, _) = capture_live(&mut r, owner, &last, true);
    commit_observed(&mut r, owner, ticket, &last).unwrap();
    // An UNANNOUNCED write moving one byte between the geometry and attribute fields
    // (same concatenation) is still detected.
    let shifted = large_batch(objects, size, |n, g, a| {
        if n == 40 {
            *g.last_mut().unwrap() ^= 1;
            let byte = g.pop().unwrap();
            a.insert(0, byte);
        }
    });
    let revision = info(&mut r, owner)["revision"].as_u64().unwrap();
    assert_eq!(
        observed(
            &mut r,
            json!({"op":"capture","owner":owner,"revision":revision,"rebuild":false}),
            &shifted
        ),
        Err("unmediated_object_payload_write")
    );
    call(
        &mut r,
        json!({"op":"release_snapshot","owner":owner,"snapshot":snapshot["snapshot"]}),
    )
    .unwrap();
    call(&mut r, json!({"op":"close","owner":owner})).unwrap();
    assert_eq!(r.retained.load(Ordering::Relaxed), 0);
}

#[test]
fn unannounced_attribute_archive_change_is_detected() {
    let mut r = Registry::default();
    let owner = live_owner(&mut r);
    let base = large_batch(2, 64, |_, _, _| {});
    let (ticket, _) = capture_live(&mut r, owner, &base, false);
    commit_observed(&mut r, owner, ticket, &base).unwrap();
    let changed = large_batch(2, 64, |n, _, attributes| {
        if n == 2 {
            *attributes.last_mut().unwrap() ^= 1;
        }
    });
    let revision = info(&mut r, owner)["revision"].as_u64().unwrap();
    assert_eq!(
        observed(
            &mut r,
            json!({"op":"capture","owner":owner,"revision":revision,"rebuild":false}),
            &changed
        ),
        Err("unmediated_object_payload_write")
    );
    assert_eq!(info(&mut r, owner)["authoritative"], false);
}

#[test]
fn unchanged_object_records_are_the_same_allocation_across_states() {
    let mut r = Registry::default();
    let owner = live_owner(&mut r);
    let base = large_batch(8, 64, |_, _, _| {});
    let (ticket, _) = capture_live(&mut r, owner, &base, false);
    commit_observed(&mut r, owner, ticket, &base).unwrap();
    let before = r.owners[&owner].state.observation.clone().unwrap();
    let edited = large_batch(8, 64, |n, g, _| {
        if n == 3 {
            g[0] ^= 1;
        }
    });
    call(
        &mut r,
        json!({"op":"mark","owner":owner,"ids":[row(3)["id"]],"moved":false}),
    )
    .unwrap();
    let (ticket, _) = capture_live(&mut r, owner, &edited, false);
    commit_observed(&mut r, owner, ticket, &edited).unwrap();
    let after = r.owners[&owner].state.observation.clone().unwrap();
    for n in 1..=8u64 {
        let id = row(n)["id"].as_str().unwrap().to_owned();
        assert_eq!(after.shares_record(&before, &id), n != 3, "object {n}");
    }
}

#[test]
fn witness_confirmation_compares_names_as_well_as_fingerprints() {
    let mut r = Registry::default();
    let owner = live_owner(&mut r);
    let data = witness(1, b"geometry");
    let renamed = {
        let mut bytes = data.clone();
        let at = 12 + 36 + 4;
        bytes[at..at + 4].copy_from_slice(b"SAME");
        bytes
    };
    let (ticket, _) = capture_live(&mut r, owner, &data, false);
    call(
        &mut r,
        json!({"op":"begin_apply","owner":owner,"ticket":ticket}),
    )
    .unwrap();
    assert!(
        observed(
            &mut r,
            json!({"op":"commit","owner":owner,"ticket":ticket}),
            &renamed
        )
        .is_err()
    );
    assert_eq!(info(&mut r, owner)["authoritative"], false);
}

#[test]
fn live_journal_capture_reuses_exact_payloads_and_rejects_unmarked_writes() {
    let mut r = Registry::default();
    let owner = live_owner(&mut r);
    let before = witness(1, b"before");
    let after = witness(1, b"after");
    let (ticket, initial) = capture_live(&mut r, owner, &before, false);
    commit_observed(&mut r, owner, ticket, &before).unwrap();
    let revision = info(&mut r, owner)["revision"].clone();
    call(
        &mut r,
        json!({"op":"mark","owner":owner,"ids":[row(1)["id"]],"moved":false}),
    )
    .unwrap();
    assert_eq!(info(&mut r, owner)["authoritative"], false);
    let (ticket, unchanged) = capture_live(&mut r, owner, &before, false);
    assert_eq!(initial, unchanged);
    commit_observed(&mut r, owner, ticket, &before).unwrap();
    assert_eq!(info(&mut r, owner)["revision"], revision);
    let revision = revision.as_u64().unwrap();
    assert_eq!(
        observed(
            &mut r,
            json!({"op":"capture","owner":owner,"revision":revision,"rebuild":false}),
            &after
        ),
        Err("unmediated_object_payload_write")
    );
    assert_eq!(info(&mut r, owner)["authoritative"], false);
    let (ticket, rebuilt) = capture_live(&mut r, owner, &after, true);
    assert_ne!(initial[0]["payload"], rebuilt[0]["payload"]);
    commit_observed(&mut r, owner, ticket, &after).unwrap();
    assert_eq!(info(&mut r, owner)["authoritative"], true);
    assert_eq!(
        call(&mut r, json!({"op":"dirty","owner":owner})).unwrap(),
        json!({"all":false,"rows":[]})
    );
}

#[test]
fn live_index_and_associations_are_native_and_unknown_membership_invalidates() {
    let mut r = Registry::default();
    let owner = live_owner(&mut r);
    let before = witness(1, b"shape");
    let (ticket, initial) = capture_live(&mut r, owner, &before, false);
    commit_observed(&mut r, owner, ticket, &before).unwrap();
    call(
        &mut r,
        json!({"op":"bind_display","owner":owner,"id":row(1)["id"],"display":"Display1"}),
    )
    .unwrap();
    let (ticket, bound) = capture_live(&mut r, owner, &before, false);
    assert_eq!(initial[0]["payload"], bound[0]["payload"]);
    assert_eq!(bound[0]["display"], "Display1");
    commit_observed(&mut r, owner, ticket, &before).unwrap();
    let revision = info(&mut r, owner)["revision"].clone();
    let empty = b"NWIDX02\0\0\0\0\0";
    assert_eq!(
        observed(
            &mut r,
            json!({"op":"index","owner":owner,"revision":revision}),
            empty
        ),
        Err("unmediated_object_index_write")
    );
    assert_eq!(info(&mut r, owner)["authoritative"], false);
}

fn index(ids: &[u64]) -> Vec<u8> {
    keyed(&ids.iter().map(|n| (*n, "")).collect::<Vec<_>>())
}

/// An NWIDX02 index whose rows name master keys ("" = none).
fn keyed(rows: &[(u64, &str)]) -> Vec<u8> {
    let mut bytes = b"NWIDX02\0".to_vec();
    bytes.extend_from_slice(&(rows.len() as u32).to_le_bytes());
    for (n, key) in rows {
        bytes.extend_from_slice(row(*n)["id"].as_str().unwrap().as_bytes());
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(b"same");
        bytes.extend_from_slice(&(key.len() as u32).to_le_bytes());
        bytes.extend_from_slice(key.as_bytes());
    }
    bytes
}

#[test]
fn native_publication_indexes_and_binds_in_one_revision_step() {
    let mut r = Registry::default();
    let owner = live_owner(&mut r);
    let before = witness(1, b"shape");
    let (ticket, _) = capture_live(&mut r, owner, &before, false);
    commit_observed(&mut r, owner, ticket, &before).unwrap();
    let current = info(&mut r, owner)["revision"].clone();
    observed(
        &mut r,
        json!({"op":"index","owner":owner,"revision":current}),
        &index(&[1]),
    )
    .unwrap();
    let base = info(&mut r, owner)["revision"].as_u64().unwrap();
    let rows = |r: &mut Registry| {
        call(r, json!({"op":"rows","owner":owner,"offset":0,"limit":16})).unwrap()["rows"].clone()
    };
    let unchanged = rows(&mut r);
    // The native adapter marks the object it inserted before publishing it.
    call(
        &mut r,
        json!({"op":"mark","owner":owner,"ids":[row(2)["id"]],"moved":false}),
    )
    .unwrap();
    let both = index(&[1, 2]);
    let publish = |revision: u64, binds: Value| json!({"op":"publish","owner":owner,"revision":revision,"binds":binds});
    let bind2 = json!([{"id":row(2)["id"],"display":"Point1"}]);

    // Refusals publish nothing: stale revision, a bind for an object that is not
    // in the document, and an empty publication.
    assert_eq!(
        observed(&mut r, publish(base + 1, bind2.clone()), &both),
        Err("stale_revision")
    );
    assert_eq!(
        observed(
            &mut r,
            publish(base, json!([{"id":row(3)["id"],"display":"Ghost"}])),
            &both
        ),
        Err("missing_uuid")
    );
    assert_eq!(
        observed(&mut r, publish(base, json!([])), &both),
        Err("publish_requires_binds")
    );
    assert_eq!(info(&mut r, owner)["revision"], base);
    assert_eq!(
        rows(&mut r),
        unchanged,
        "a refused publication changed rows"
    );

    // Membership and the display association land together: exactly one step.
    let published = observed(&mut r, publish(base, bind2), &both).unwrap();
    assert_eq!(published["revision"], base + 1);
    let after = rows(&mut r);
    assert_eq!(after.as_array().unwrap().len(), 2);
    assert_eq!(after[1]["id"], row(2)["id"]);
    assert_eq!(after[1]["display"], "Point1");
    // Replaying the same publication is refused as stale, not applied twice.
    assert_eq!(
        observed(
            &mut r,
            publish(base, json!([{"id":row(2)["id"],"display":"Point1"}])),
            &both
        ),
        Err("stale_revision")
    );
    // Binds still apply when membership is unchanged (a re-association only).
    let rebound = observed(
        &mut r,
        publish(base + 1, json!([{"id":row(2)["id"],"display":"Point7"}])),
        &both,
    )
    .unwrap();
    assert_eq!(rebound["revision"], base + 2);
    assert_eq!(rows(&mut r)[1]["display"], "Point7");
}

#[test]
fn witnessed_changes_require_fresh_payload_and_confirmed_host_state() {
    let mut r = Registry::default();
    let owner = create(&mut r, vec![]);
    let before = witness(1, b"point at one");
    let after = witness(1, b"point at ninety nine");
    let ticket = prepare_observed(&mut r, owner, 0, row(1), &before).unwrap();
    call(
        &mut r,
        json!({"op":"begin_apply","owner":owner,"ticket":ticket}),
    )
    .unwrap();
    assert_eq!(
        call(&mut r, json!({"op":"commit","owner":owner,"ticket":ticket})),
        Err("observation_confirmation_required")
    );
    observed(
        &mut r,
        json!({"op":"commit","owner":owner,"ticket":ticket}),
        &before,
    )
    .unwrap();
    assert_eq!(info(&mut r, owner)["revision"], 1);
    assert_eq!(
        prepare_observed(&mut r, owner, 1, row(1), &after),
        Err("changed_object_reused_payload")
    );
    assert_eq!(info(&mut r, owner)["pending"], false);
    let mut replacement = row(1);
    replacement["payload"] = json!(2);
    let ticket = prepare_observed(&mut r, owner, 1, replacement, &after).unwrap();
    assert_eq!(
        commit_observed(&mut r, owner, ticket, &before),
        Err("observation_commit_mismatch")
    );
    assert_eq!(info(&mut r, owner)["authoritative"], false);
    assert_eq!(info(&mut r, owner)["pending"], false);
    assert_eq!(
        call(&mut r, json!({"op":"abort","owner":owner,"ticket":ticket})),
        Err("invalid_ticket")
    );
}

#[test]
fn witnessed_snapshot_restore_and_unmediated_change_invalidation() {
    let mut r = Registry::default();
    let owner = create(&mut r, vec![]);
    let before = witness(1, b"first");
    let after = witness(1, b"second");
    let ticket = prepare_observed(&mut r, owner, 0, row(1), &before).unwrap();
    commit_observed(&mut r, owner, ticket, &before).unwrap();
    let snap = call(&mut r, json!({"op":"snapshot","owner":owner})).unwrap()["snapshot"]
        .as_u64()
        .unwrap();
    let retained = r.retained.load(Ordering::Relaxed);
    let noop = prepare_observed(&mut r, owner, 1, row(1), &before).unwrap();
    assert_eq!(
        commit_observed(&mut r, owner, noop, &before).unwrap()["revision"],
        1
    );
    assert!(r.retained.load(Ordering::Relaxed) >= retained);
    let mut replacement = row(1);
    replacement["payload"] = json!(2);
    let ticket = prepare_observed(&mut r, owner, 1, replacement, &after).unwrap();
    commit_observed(&mut r, owner, ticket, &after).unwrap();
    let ticket = call(
        &mut r,
        json!({"op":"prepare_restore","owner":owner,"revision":2,"snapshot":snap}),
    )
    .unwrap()["ticket"]
        .as_u64()
        .unwrap();
    commit_observed(&mut r, owner, ticket, &before).unwrap();
    assert_eq!(
        observed(
            &mut r,
            json!({"op":"check","owner":owner,"revision":3}),
            &before
        )
        .unwrap()["matches"],
        true
    );
    let reply = observed(
        &mut r,
        json!({"op":"check","owner":owner,"revision":3}),
        &after,
    )
    .unwrap();
    assert_eq!(reply["matches"], false);
    assert_eq!(reply["revision"], 4);
    assert_eq!(info(&mut r, owner)["authoritative"], false);
    assert_eq!(
        call(&mut r, json!({"op":"snapshot","owner":owner})),
        Err("authority_invalid")
    );
}

#[test]
fn witnessed_states_cannot_be_downgraded_to_unobserved_edits() {
    let mut r = Registry::default();
    let owner = create(&mut r, vec![]);
    let bytes = witness(1, b"geometry");
    let unobserved = call(&mut r, json!({"op":"snapshot","owner":owner})).unwrap()["snapshot"]
        .as_u64()
        .unwrap();
    let ticket = prepare_observed(&mut r, owner, 0, row(1), &bytes).unwrap();
    commit_observed(&mut r, owner, ticket, &bytes).unwrap();
    assert_eq!(
        call(
            &mut r,
            json!({"op":"prepare_restore","owner":owner,"revision":1,"snapshot":unobserved})
        ),
        Err("observation_required")
    );
    assert_eq!(
        call(
            &mut r,
            json!({"op":"prepare","owner":owner,"revision":1,"rows":[row(1)],"rebuild":false})
        ),
        Err("observation_required")
    );
    assert_eq!(
        call(
            &mut r,
            json!({"op":"prepare_edits","owner":owner,"revision":1,"edits":[]})
        ),
        Err("observation_required")
    );
    let mut wrong_name = row(1);
    wrong_name["name"] = json!("wrong");
    assert_eq!(
        prepare_observed(&mut r, owner, 1, wrong_name, &bytes),
        Err("observation_name_mismatch")
    );
    let mut missing_payload = row(1);
    missing_payload["payload"] = Value::Null;
    assert_eq!(
        prepare_observed(&mut r, owner, 1, missing_payload, &bytes),
        Err("observation_payload_required")
    );
    call(&mut r, json!({"op":"close","owner":owner})).unwrap();
    assert_eq!(r.retained.load(Ordering::Relaxed), 0);
}

#[test]
fn payload_reservations_are_nonpointer_monotonic_and_bounded() {
    let mut r = Registry::default();
    let owner = create(&mut r, vec![]);
    let first = call(
        &mut r,
        json!({"op":"reserve_payloads","owner":owner,"count":3}),
    )
    .unwrap();
    assert_eq!(first["count"], 3);
    assert_eq!(first["first"], owner + 1);
    assert_eq!(info(&mut r, owner)["revision"], 0);
    for count in [0, MAX_ROWS + 1] {
        assert_eq!(
            call(
                &mut r,
                json!({"op":"reserve_payloads","owner":owner,"count":count})
            ),
            Err("payload_reservation_limit")
        );
    }
    let next = call(
        &mut r,
        json!({"op":"reserve_payloads","owner":owner,"count":1}),
    )
    .unwrap();
    assert_eq!(next["first"], owner + 4);
    call(&mut r, json!({"op":"close","owner":owner})).unwrap();
    assert_eq!(
        call(
            &mut r,
            json!({"op":"reserve_payloads","owner":owner,"count":1})
        ),
        Err("invalid_owner")
    );
    assert!(create(&mut r, vec![]) > owner + 4);
}

#[test]
fn batched_edits_preserve_order_associations_and_fail_atomically() {
    let mut r = Registry::default();
    let a = create(&mut r, vec![row(1), row(2), row(3)]);
    let edits = json!([
        {"kind":"delete","id":row(2)["id"]},
        {"kind":"replace","row":row(1),"append":true},
        {"kind":"bind","id":row(3)["id"],"display":"Display3"},
        {"kind":"add","row":row(4)}
    ]);
    let t = call(
        &mut r,
        json!({"op":"prepare_edits","owner":a,"revision":0,"edits":edits}),
    )
    .unwrap()["ticket"]
        .as_u64()
        .unwrap();
    apply(&mut r, a, t);
    let mut third = row(3);
    third["display"] = json!("Display3");
    let actual = call(&mut r, json!({"op":"rows","owner":a,"offset":0,"limit":10})).unwrap();
    assert_eq!(actual["rows"], json!([third, row(1), row(4)]));
    assert_eq!(
        call(
            &mut r,
            json!({"op":"prepare_edits","owner":a,"revision":1,"edits":[
                {"kind":"delete","id":row(1)["id"]}, {"kind":"add","row":row(3)}
            ]})
        ),
        Err("duplicate_uuid")
    );
    assert_eq!(info(&mut r, a)["count"], 3);
    assert_eq!(info(&mut r, a)["pending"], false);
}

#[test]
fn resource_limits_and_exhaustion_refuse_without_partial_publication() {
    let mut r = Registry::default();
    let a = create(&mut r, vec![row(1)]);
    let charged = r.retained.load(Ordering::Relaxed);
    r.retained.store(MAX_RETAINED, Ordering::Relaxed);
    assert_eq!(
        call(
            &mut r,
            json!({"op":"prepare","owner":a,"revision":0,"rows":[row(2)],"rebuild":false})
        ),
        Err("retained_limit")
    );
    r.retained.store(charged, Ordering::Relaxed);
    assert_eq!(info(&mut r, a)["pending"], false);
    assert_eq!(info(&mut r, a)["revision"], 0);
    let mut bad = row(2);
    bad["name"] = json!("x".repeat(MAX_TEXT + 1));
    assert_eq!(
        call(&mut r, json!({"op":"create","rows":[bad]})),
        Err("text_limit")
    );
    let before = r.retained.load(Ordering::Relaxed);
    for _ in 0..MAX_SNAPSHOTS {
        call(&mut r, json!({"op":"snapshot","owner":a})).unwrap();
    }
    assert_eq!(
        r.retained.load(Ordering::Relaxed),
        before,
        "snapshots share immutable state"
    );
    assert_eq!(
        call(&mut r, json!({"op":"snapshot","owner":a})),
        Err("snapshot_limit")
    );
    r.next = u64::MAX;
    assert_eq!(
        call(
            &mut r,
            json!({"op":"prepare","owner":a,"revision":0,"rows":[],"rebuild":false})
        ),
        Err("handle_exhausted")
    );
    assert_eq!(r.retained.load(Ordering::Relaxed), before);
    assert_eq!(info(&mut r, a)["pending"], false);
}

#[test]
fn identity_order_duplicate_names_and_noop_revision() {
    let mut r = Registry::default();
    let owner = create(&mut r, vec![row(2), row(1)]);
    let page = call(
        &mut r,
        json!({"op":"rows","owner":owner,"offset":0,"limit":10}),
    )
    .unwrap();
    assert_eq!(page["rows"], json!([row(2), row(1)]));
    let found = call(
        &mut r,
        json!({"op":"find_name","owner":owner,"name":"SAME"}),
    )
    .unwrap();
    assert_eq!(found["id"], row(2)["id"]);
    let ticket = prepare(&mut r, owner, 0, vec![row(2), row(1)]);
    assert_eq!(apply(&mut r, owner, ticket)["revision"], 0);
    let ticket = prepare(&mut r, owner, 0, vec![row(1), row(2)]);
    assert_eq!(apply(&mut r, owner, ticket)["revision"], 1);
}

#[test]
fn stale_and_cross_owner_tickets_refuse_without_consuming() {
    let mut r = Registry::default();
    let a = create(&mut r, vec![]);
    let b = create(&mut r, vec![]);
    assert_eq!(
        call(
            &mut r,
            json!({"op":"prepare","owner":a,"revision":1,"rows":[],"rebuild":false})
        ),
        Err("stale_revision")
    );
    let ticket = prepare(&mut r, a, 0, vec![row(1)]);
    assert_eq!(
        call(
            &mut r,
            json!({"op":"begin_apply","owner":b,"ticket":ticket})
        ),
        Err("invalid_ticket")
    );
    assert_eq!(
        call(&mut r, json!({"op":"commit","owner":a,"ticket":ticket})),
        Err("apply_not_started")
    );
    assert_eq!(info(&mut r, a)["revision"], 0);
    assert_eq!(apply(&mut r, a, ticket)["revision"], 1);
    assert_eq!(
        call(&mut r, json!({"op":"commit","owner":a,"ticket":ticket})),
        Err("invalid_ticket")
    );
}

#[test]
fn prepared_abort_is_safe_but_applied_abort_is_not() {
    let mut r = Registry::default();
    let a = create(&mut r, vec![row(1)]);
    let t = prepare(&mut r, a, 0, vec![]);
    call(&mut r, json!({"op":"abort","owner":a,"ticket":t})).unwrap();
    assert_eq!(info(&mut r, a)["revision"], 0);
    let t = prepare(&mut r, a, 0, vec![]);
    call(&mut r, json!({"op":"begin_apply","owner":a,"ticket":t})).unwrap();
    assert_eq!(info(&mut r, a)["authoritative"], false);
    assert_eq!(
        call(&mut r, json!({"op":"abort","owner":a,"ticket":t})),
        Err("possibly_applied")
    );
    assert_eq!(
        call(&mut r, json!({"op":"snapshot","owner":a})),
        Err("transaction_pending")
    );
    call(&mut r, json!({"op":"invalidate","owner":a})).unwrap();
    assert_eq!(
        call(&mut r, json!({"op":"commit","owner":a,"ticket":t})),
        Err("invalid_ticket")
    );
    assert_eq!(
        call(&mut r, json!({"op":"rows","owner":a,"offset":0,"limit":1})),
        Err("authority_invalid")
    );
    assert_eq!(
        call(
            &mut r,
            json!({"op":"prepare","owner":a,"revision":1,"rows":[],"rebuild":false})
        ),
        Err("authority_invalid")
    );
    let t = call(
        &mut r,
        json!({"op":"prepare","owner":a,"revision":1,"rows":[],"rebuild":true}),
    )
    .unwrap()["ticket"]
        .as_u64()
        .unwrap();
    assert_eq!(apply(&mut r, a, t)["revision"], 2);
    assert_eq!(info(&mut r, a)["authoritative"], true);
}

#[test]
fn immutable_snapshots_are_owner_scoped_and_restore_is_transactional() {
    let mut r = Registry::default();
    let a = create(&mut r, vec![row(1), row(2)]);
    let b = create(&mut r, vec![]);
    let s = call(&mut r, json!({"op":"snapshot","owner":a})).unwrap()["snapshot"]
        .as_u64()
        .unwrap();
    let t = prepare(&mut r, a, 0, vec![row(2)]);
    apply(&mut r, a, t);
    assert_eq!(
        call(
            &mut r,
            json!({"op":"prepare_restore","owner":b,"revision":0,"snapshot":s})
        ),
        Err("invalid_snapshot")
    );
    let t = call(
        &mut r,
        json!({"op":"prepare_restore","owner":a,"revision":1,"snapshot":s}),
    )
    .unwrap()["ticket"]
        .as_u64()
        .unwrap();
    assert_eq!(info(&mut r, a)["count"], 1);
    assert_eq!(apply(&mut r, a, t)["count"], 2);
    call(
        &mut r,
        json!({"op":"release_snapshot","owner":a,"snapshot":s}),
    )
    .unwrap();
    assert_eq!(
        call(
            &mut r,
            json!({"op":"prepare_restore","owner":a,"revision":2,"snapshot":s})
        ),
        Err("invalid_snapshot")
    );
}

#[test]
fn malformed_rows_and_bounded_queries_refuse() {
    let mut r = Registry::default();
    assert_eq!(
        call(&mut r, json!({"op":"create","rows":[row(1),row(1)]})),
        Err("duplicate_uuid")
    );
    for id in [
        "",
        "00000000-0000-0000-0000-000000000000",
        "00000000-0000-0000-0000-00000000000G",
    ] {
        let mut bad = row(1);
        bad["id"] = json!(id);
        assert_eq!(
            call(&mut r, json!({"op":"create","rows":[bad]})),
            Err("invalid_uuid")
        );
    }
    let mut bad = row(1);
    bad["payload"] = json!(0);
    assert_eq!(
        call(&mut r, json!({"op":"create","rows":[bad]})),
        Err("invalid_payload")
    );
    let a = create(&mut r, vec![]);
    assert_eq!(
        call(
            &mut r,
            json!({"op":"rows","owner":a,"offset":0,"limit":MAX_PAGE+1})
        ),
        Err("page_limit")
    );
    assert_eq!(
        call(&mut r, json!({"op":"rows","owner":a,"offset":1,"limit":1})),
        Err("invalid_offset")
    );
    assert!(serde_json::from_value::<Request>(json!({"op":"info","owner":a,"extra":0})).is_err());
}

#[test]
fn close_releases_memory_snapshots_and_pending_state_handles_never_reuse() {
    let mut r = Registry::default();
    let a = create(&mut r, vec![row(1)]);
    call(&mut r, json!({"op":"snapshot","owner":a})).unwrap();
    prepare(&mut r, a, 0, vec![row(2)]);
    assert!(r.retained.load(Ordering::Relaxed) > 0);
    call(&mut r, json!({"op":"close","owner":a})).unwrap();
    assert_eq!(r.retained.load(Ordering::Relaxed), 0);
    let b = create(&mut r, vec![]);
    assert!(b > a);
    assert_eq!(
        call(&mut r, json!({"op":"info","owner":a})),
        Err("invalid_owner")
    );
}

#[test]
fn second_prepare_and_repeated_begin_are_refused() {
    let mut r = Registry::default();
    let a = create(&mut r, vec![]);
    let t = prepare(&mut r, a, 0, vec![row(1)]);
    assert_eq!(
        call(
            &mut r,
            json!({"op":"prepare","owner":a,"revision":0,"rows":[],"rebuild":false})
        ),
        Err("transaction_pending")
    );
    call(&mut r, json!({"op":"begin_apply","owner":a,"ticket":t})).unwrap();
    assert_eq!(
        call(&mut r, json!({"op":"begin_apply","owner":a,"ticket":t})),
        Err("possibly_applied")
    );
}

// Test producer hashes final canonical bytes through the real recovered producer.
fn compact(full: &[u8]) -> Vec<u8> {
    let rows = crate::observation::decode(full).unwrap();
    let mut out = b"NWWIT01\0".to_vec();
    out.extend_from_slice(&crate::observation::FINGERPRINT_SCHEME.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(rows.len() as u32).to_le_bytes());
    for row in rows {
        out.extend_from_slice(row.id.as_bytes());
        out.extend_from_slice(&(row.name.len() as u32).to_le_bytes());
        out.extend_from_slice(row.name.as_bytes());
        out.extend_from_slice(&(row.geometry.len() as u64).to_le_bytes());
        out.extend_from_slice(&(row.attributes.len() as u64).to_le_bytes());
        out.extend_from_slice(&super::object_witness::fingerprint(&row));
    }
    out
}

#[test]
fn compact_full_prepare_check_commit_restore_and_retained_sharing() {
    for compact_first in [false, true] {
        let full = witness(1, b"geometry");
        let packed = compact(&full);
        let (first, second) = if compact_first {
            (&packed, &full)
        } else {
            (&full, &packed)
        };
        let mut r = Registry::default();
        let owner = create(&mut r, vec![]);
        let ticket = prepare_observed(&mut r, owner, 0, row(1), first).unwrap();
        commit_observed(&mut r, owner, ticket, second).unwrap();
        let saved =
            call(&mut r, json!({"op":"snapshot","owner":owner})).unwrap()["snapshot"].clone();
        let before = r.owner(owner).unwrap().state.observation.clone().unwrap();
        let revision = info(&mut r, owner)["revision"].clone();
        assert_eq!(
            observed(
                &mut r,
                json!({"op":"check","owner":owner,"revision":revision}),
                second
            )
            .unwrap()["matches"],
            true
        );
        let ticket =
            prepare_observed(&mut r, owner, revision.as_u64().unwrap(), row(1), second).unwrap();
        commit_observed(&mut r, owner, ticket, first).unwrap();
        let after = r.owner(owner).unwrap().state.observation.clone().unwrap();
        assert!(before.shares_record(&after, row(1)["id"].as_str().unwrap()));
        assert!(r.retained.load(Ordering::Relaxed) < 16384);
        let revision = info(&mut r, owner)["revision"].clone();
        let ticket = call(
            &mut r,
            json!({"op":"prepare_restore","owner":owner,"revision":revision,"snapshot":saved}),
        )
        .unwrap()["ticket"]
            .as_u64()
            .unwrap();
        commit_observed(&mut r, owner, ticket, second).unwrap();
        drop(before);
        drop(after);
        call(
            &mut r,
            json!({"op":"release_snapshot","owner":owner,"snapshot":saved}),
        )
        .unwrap();
        call(&mut r, json!({"op":"close","owner":owner})).unwrap();
        assert_eq!(r.retained.load(Ordering::Relaxed), 0);
    }
}

#[test]
fn compact_tail_changes_and_malformed_prepare_are_atomic() {
    let base = large_batch(2, 64, |_, _, _| {});
    for attribute in [false, true] {
        let changed = large_batch(2, 64, |n, g, a| {
            if n == 2 {
                *if attribute { a } else { g }.last_mut().unwrap() ^= 1;
            }
        });
        let mut r = Registry::default();
        let owner = live_owner(&mut r);
        let (ticket, _) = capture_live(&mut r, owner, &compact(&base), false);
        commit_observed(&mut r, owner, ticket, &base).unwrap();
        let state = info(&mut r, owner);
        let retained = r.retained.load(Ordering::Relaxed);
        let mut bad = compact(&base);
        bad.push(0);
        assert!(
            observed(
                &mut r,
                json!({"op":"capture","owner":owner,"revision":state["revision"],"rebuild":false}),
                &bad
            )
            .is_err()
        );
        assert_eq!(info(&mut r, owner), state);
        assert_eq!(r.retained.load(Ordering::Relaxed), retained);
        assert_eq!(
            observed(
                &mut r,
                json!({"op":"capture","owner":owner,"revision":state["revision"],"rebuild":false}),
                &compact(&changed)
            ),
            Err("unmediated_object_payload_write")
        );
    }
}

#[test]
fn compact_protocol_bounds_and_cross_transport_lengths() {
    use crate::observation::{MAX_ARCHIVE, MAX_BATCH, MAX_ROWS, decode, decode_index};
    let full = witness(1, b"geometry");
    let packed = compact(&full);
    assert!(decode_index(&packed).is_err());
    for end in 0..packed.len() {
        assert!(decode(&packed[..end]).is_err(), "prefix {end}");
    }
    for (offset, value, error) in [
        (8, 2, "observation_scheme"),
        (12, 1, "observation_flags"),
        (16, MAX_ROWS as u32 + 1, "observation_row_limit"),
    ] {
        let mut bad = packed.clone();
        bad[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert_eq!(decode(&bad), Err(error));
    }
    let mut duplicate = packed.clone();
    duplicate[16..20].copy_from_slice(&2u32.to_le_bytes());
    duplicate.extend_from_slice(&packed[20..]);
    assert_eq!(decode(&duplicate), Err("duplicate_uuid"));
    for (offset, value, error) in [
        (20, b'X', "invalid_uuid"),
        (60, 255, "observation_name_utf8"),
        (60, 0, "observation_name_nul"),
    ] {
        let mut bad = packed.clone();
        bad[offset] = value;
        assert_eq!(decode(&bad), Err(error));
    }
    let mut name_limit = packed.clone();
    name_limit[56..60].copy_from_slice(&4097u32.to_le_bytes());
    assert_eq!(decode(&name_limit), Err("observation_field_limit"));
    let mut trailing = packed.clone();
    trailing.push(0);
    assert_eq!(decode(&trailing), Err("observation_trailing_bytes"));
    let mut batch_limit = vec![0; MAX_BATCH + 1];
    batch_limit[..8].copy_from_slice(b"NWWIT01\0");
    assert_eq!(decode(&batch_limit), Err("observation_batch_limit"));
    let length_offset = 20 + 36 + 4 + 4;
    for (g, a, error) in [
        (0u64, 1u64, "observation_empty_archive"),
        (u64::MAX, 1, "observation_length"),
    ] {
        let mut bad = packed.clone();
        bad[length_offset..length_offset + 8].copy_from_slice(&g.to_le_bytes());
        bad[length_offset + 8..length_offset + 16].copy_from_slice(&a.to_le_bytes());
        assert_eq!(decode(&bad), Err(error));
    }
    let mut huge = packed.clone();
    huge[length_offset..length_offset + 8].copy_from_slice(&(MAX_ARCHIVE as u64 + 1).to_le_bytes());
    assert!(decode(&huge).is_ok());
    let retained = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let w = super::object_witness::Witness::build(&full, None, &retained).unwrap();
    assert!(w.matches(&packed).unwrap());
    assert!(
        !w.matches(&huge).unwrap(),
        "lengths cannot be substituted with an unchanged digest"
    );
    let mut oversized = full.clone();
    oversized[56..60].copy_from_slice(&((MAX_ARCHIVE + 1) as u32).to_le_bytes());
    assert!(decode(&oversized).is_err());
    assert_eq!(
        decode(&vec![0; MAX_BATCH + 1]),
        Err("observation_batch_limit")
    );
}

#[test]
fn verification_witness_is_stable_scoped_fresh_and_read_only() {
    let mut r = Registry::default();
    let owner = create(&mut r, vec![row(1)]);
    let data = witness(1, b"exact geometry");
    let request = json!({"op":"verification_witness","owner":owner,"revision":0,
        "id":row(1)["id"],"units":"Millimeters","tolerance":0.01,"master":"ab12"});
    let before = info(&mut r, owner);
    let token = observed(&mut r, request.clone(), &data).unwrap();
    assert_eq!(token, observed(&mut r, request.clone(), &data).unwrap());
    assert_eq!(
        before,
        info(&mut r, owner),
        "reads must not publish or create history"
    );
    assert_ne!(
        token,
        observed(&mut r, request.clone(), &witness(1, b"edited geometry")).unwrap()
    );
    for (key, value) in [
        ("master", json!("ab13")),
        ("units", json!("Inches")),
        ("tolerance", json!(0.02)),
    ] {
        let mut changed = request.clone();
        changed[key] = value;
        assert_ne!(token, observed(&mut r, changed, &data).unwrap(), "{key}");
    }
    let other = create(&mut r, vec![row(1)]);
    let mut changed = request.clone();
    changed["owner"] = json!(other);
    assert_ne!(token, observed(&mut r, changed, &data).unwrap());
    let mut stale = request.clone();
    stale["revision"] = json!(1);
    assert_eq!(observed(&mut r, stale, &data), Err("stale_revision"));
    let mut absent = request.clone();
    absent["id"] = row(2)["id"].clone();
    assert_eq!(observed(&mut r, absent, &data), Err("missing_input_id"));
    assert!(observed(&mut r, request.clone(), b"NWIDX02\0").is_err());
    let ticket = prepare(&mut r, owner, 0, vec![row(1)]);
    assert_eq!(
        observed(&mut r, request.clone(), &data),
        Err("transaction_pending")
    );
    call(&mut r, json!({"op":"abort","owner":owner,"ticket":ticket})).unwrap();
    call(&mut r, json!({"op":"invalidate","owner":owner})).unwrap();
    assert_eq!(observed(&mut r, request, &data), Err("authority_invalid"));
}

#[test]
fn verification_witness_uses_full_and_compact_canonical_record_identity() {
    let mut registry = Registry::default();
    let owner = create(&mut registry, vec![row(1), row(2)]);
    let request = json!({"op":"verification_witness","owner":owner,"revision":0,
        "id":row(1)["id"],"units":"Millimeters","tolerance":0.01,"master":"ab12"});
    let full = witness(1, b"exact geometry");
    let packed = compact(&full);
    let before = info(&mut registry, owner);
    let retained = registry.retained.load(Ordering::Relaxed);
    let token = observed(&mut registry, request.clone(), &full).unwrap();
    assert_eq!(
        token,
        observed(&mut registry, request.clone(), &packed).unwrap()
    );
    // Compact witnesses keep no archive slices. Their canonical lengths must still
    // bind identity, including lengths larger than the full-archive transport cap.
    let length_at = 20 + 36 + 4 + 4;
    for (offset, value) in [
        (length_at, b"exact geometry".len() as u64 + 1),
        (length_at, crate::observation::MAX_ARCHIVE as u64 + 1),
        (length_at + 8, 100),
    ] {
        let mut changed = packed.clone();
        changed[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        assert_ne!(
            token,
            observed(&mut registry, request.clone(), &changed).unwrap(),
            "compact canonical length substitution must change verification identity"
        );
    }
    for offset in [60, packed.len() - 1] {
        let mut changed = packed.clone();
        changed[offset] ^= 1;
        assert_ne!(
            token,
            observed(&mut registry, request.clone(), &changed).unwrap()
        );
    }
    let two = large_batch(2, 8, |_, _, _| {});
    let compact_two = compact(&two);
    let ordered = observed(&mut registry, request.clone(), &two).unwrap();
    assert_eq!(
        ordered,
        observed(&mut registry, request.clone(), &compact_two).unwrap()
    );
    for (data, header) in [(&two, 12), (&compact_two, 20)] {
        let row_bytes = (data.len() - header) / 2;
        let mut reversed = data[..header].to_vec();
        reversed.extend_from_slice(&data[header + row_bytes..]);
        reversed.extend_from_slice(&data[header..header + row_bytes]);
        assert_ne!(
            ordered,
            observed(&mut registry, request.clone(), &reversed).unwrap(),
            "ordered membership is part of verification scope"
        );
    }
    let changed = witness(1, b"new geometry");
    assert_ne!(
        token,
        observed(&mut registry, request.clone(), &compact(&changed)).unwrap()
    );
    assert_eq!(
        before,
        info(&mut registry, owner),
        "verification must remain read-only"
    );
    assert_eq!(retained, registry.retained.load(Ordering::Relaxed));
}

#[test]
fn verification_witness_preserves_tolerance_through_the_json_wire() {
    let mut registry = Registry::default();
    let owner = create(&mut registry, vec![row(1)]);
    let data = witness(1, b"exact geometry");
    for center in [1e-12_f64, 1e-9, 1e-6, 0.001, 0.01, 1.0] {
        for delta in 0..32 {
            let tolerance = f64::from_bits(center.to_bits() + delta);
            let request = json!({"op":"verification_witness","owner":owner,"revision":0,
                "id":row(1)["id"],"units":"Millimeters","tolerance":tolerance,"master":""});
            let expected = observed(&mut registry, request.clone(), &data).unwrap();
            let actual = registry
                .observe(serde_json::from_str(&request.to_string()).unwrap(), &data)
                .unwrap();
            assert_eq!(
                actual,
                expected,
                "JSON wire changed document tolerance bits {:016x}",
                tolerance.to_bits()
            );
        }
    }
}

#[test]
fn canonical_fingerprint_frames_geometry_independently_of_record_lengths() {
    let row = |geometry, attributes| crate::observation::Object {
        id: "00000000-0000-0000-0000-000000000001",
        name: "",
        geometry,
        attributes,
        master: "",
        compact: None,
    };
    assert_ne!(
        super::object_witness::fingerprint(&row(b"a", b"bc")),
        super::object_witness::fingerprint(&row(b"ab", b"c")),
        "canonical digest must frame fields even when record lengths are checked separately"
    );
}

/// A1 step 4: the binding holder's publications DERIVE the bindings natively: the
/// `index` witness (NWIDX02) binds each object to the live master its geometry names
/// and unbinds removed ones; the `masters` witness of named objects (add, replace,
/// paste, in-place edit, delete) does the same for just those. Another holder's
/// publication of the same UUIDs (a library candidate) changes nothing, and a closed
/// owner no longer drives the bindings.
#[test]
fn binding_owner_publications_derive_bindings_natively() {
    let _serial = crate::master_store::BINDINGS_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    use crate::master_store::{object_id_of, with_store};
    let (a, b, c) = (0xa154_0001, 0xa154_0002, 0xa154_0003);
    let id = |n: u64| object_id_of(row(n)["id"].as_str().unwrap()).unwrap();
    let (k1, k2) = ("m-a1step4-one", "m-a1step4-two");
    let (g1, g2) = with_store(|s| {
        let (g1, _) = s.put(k1.as_bytes(), b"exact-1", b"TopoDS_Solid")?;
        let (g2, _) = s.put(k2.as_bytes(), b"exact-2", b"TopoDS_Solid")?;
        Ok((g1, g2))
    })
    .unwrap();
    let mut r = Registry::process();
    let document = live_owner(&mut r);
    let candidate = live_owner(&mut r);
    with_store(|s| {
        s.set_binding_owner(document);
        Ok(())
    })
    .unwrap();
    let bound = |n: u64| {
        with_store(|s| s.object_master(&id(n)))
            .ok()
            .map(|(k, g)| (k.to_string(), g))
    };
    let index_op = |r: &mut Registry, owner: u64, rows: &[(u64, &str)]| {
        let revision = info(r, owner)["revision"].clone();
        observed(
            r,
            json!({"op":"index","owner":owner,"revision":revision}),
            &keyed(rows),
        )
    };
    // The candidate indexes the shared UUIDs first: nothing binds.
    index_op(&mut r, candidate, &[(a, k1), (b, k1), (c, "")]).unwrap();
    assert_eq!(
        bound(a),
        None,
        "a candidate's publication bound the document"
    );
    // The document's first publication binds every keyed object, at the live generation.
    index_op(&mut r, document, &[(a, k1), (b, k1), (c, "")]).unwrap();
    assert_eq!(bound(a), Some((k1.into(), g1)));
    assert_eq!(bound(b), Some((k1.into(), g1)));
    assert_eq!(bound(c), None);
    // An in-place edit of `b` (a NEW key) and an add of `c` naming a master, published
    // for exactly those objects.
    let masters = |r: &mut Registry, owner: u64, ids: &[u64], rows: &[(u64, &str)]| {
        let ids: Vec<_> = ids.iter().map(|n| row(*n)["id"].clone()).collect();
        observed(
            r,
            json!({"op":"masters","owner":owner,"ids":ids}),
            &keyed(rows),
        )
    };
    let reply = masters(&mut r, document, &[b, c], &[(b, k2), (c, k1)]).unwrap();
    assert_eq!(
        (reply["bound"].as_u64(), reply["released"].as_u64()),
        (Some(2), Some(0))
    );
    assert_eq!(bound(b), Some((k2.into(), g2)));
    assert_eq!(bound(c), Some((k1.into(), g1)));
    // A row nobody named is refused by name and changes nothing.
    assert_eq!(
        masters(&mut r, document, &[b], &[(b, ""), (c, "")]),
        Err("unrequested_master_row")
    );
    assert_eq!(bound(b), Some((k2.into(), g2)));
    // A named id missing from the witness was deleted: it unbinds.
    masters(&mut r, document, &[c], &[]).unwrap();
    assert_eq!(bound(c), None);
    // A complete witness (the whole document) binds every row and releases every
    // bound object it does not list; it names no ids.
    let complete = |r: &mut Registry, owner: u64, ids: Value, rows: &[(u64, &str)]| {
        observed(
            r,
            json!({"op":"masters","owner":owner,"ids":ids,"complete":true}),
            &keyed(rows),
        )
    };
    assert_eq!(
        complete(&mut r, document, json!([row(a)["id"]]), &[]),
        Err("complete_masters_names_no_ids")
    );
    let reply = complete(&mut r, document, json!([]), &[(a, k1), (c, k2)]).unwrap();
    assert_eq!(
        (reply["bound"].as_u64(), reply["released"].as_u64()),
        (Some(1), Some(1))
    );
    assert_eq!((bound(b), bound(c)), (None, Some((k2.into(), g2))));
    complete(&mut r, document, json!([]), &[(a, k1), (b, k2), (c, "")]).unwrap();
    assert_eq!((bound(b), bound(c)), (Some((k2.into(), g2)), None));
    // The candidate deletes `a` from ITS document: the document's binding stays.
    call(
        &mut r,
        json!({"op":"mark","owner":candidate,"ids":[row(a)["id"]],"moved":true}),
    )
    .unwrap();
    index_op(&mut r, candidate, &[(b, ""), (c, "")]).unwrap();
    masters(&mut r, candidate, &[a, b], &[]).unwrap();
    assert_eq!(
        bound(a),
        Some((k1.into(), g1)),
        "a candidate's removal unbound the document"
    );
    assert_eq!(bound(b), Some((k2.into(), g2)));
    // The document's own native delete of `a` releases exactly `a`.
    call(
        &mut r,
        json!({"op":"mark","owner":document,"ids":[row(a)["id"]],"moved":true}),
    )
    .unwrap();
    index_op(&mut r, document, &[(b, k2), (c, "")]).unwrap();
    assert_eq!(bound(a), None, "a published removal left the object bound");
    assert_eq!(bound(b), Some((k2.into(), g2)));
    // A closed owner stops driving the bindings.
    call(&mut r, json!({"op":"close","owner":candidate})).unwrap();
    assert_eq!(
        with_store(|s| Ok(s.binding_owner())),
        Ok(document),
        "another owner closed"
    );
    call(&mut r, json!({"op":"close","owner":document})).unwrap();
    assert_eq!(
        with_store(|s| Ok(s.binding_owner())),
        Ok(0),
        "a closed owner still drives"
    );
    assert_eq!(bound(b), None, "a closed holder's bindings outlived it");
    with_store(|s| {
        s.drop_key(k1.as_bytes(), g1)?;
        s.drop_key(k2.as_bytes(), g2)
    })
    .unwrap();
}

#[test]
fn a_test_registry_never_drives_the_process_bindings() {
    assert!(!Registry::default().drives_bindings);
    assert!(Registry::process().drives_bindings);
}

/// A1 step 5: the document switch is native. With no published document (headless)
/// the most recently edited document claims the bindings; once the host publishes a
/// document only it may claim, and a candidate's claim changes nothing. A claim and
/// its complete publication are one request.
#[test]
fn claim_masters_enforces_the_published_document_and_headless_rules() {
    let _serial = crate::master_store::BINDINGS_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    use crate::master_store::{object_id_of, with_store};
    let (a, b) = (0xa155_0001, 0xa155_0002);
    let id = |n: u64| object_id_of(row(n)["id"].as_str().unwrap()).unwrap();
    let key = "m-a1step5-one";
    let generation =
        with_store(|s| Ok(s.put(key.as_bytes(), b"exact", b"TopoDS_Solid")?.0)).unwrap();
    let bound = |n: u64| with_store(|s| s.object_master(&id(n))).ok().map(|(_, g)| g);
    let holder = || with_store(|s| Ok(s.binding_owner())).unwrap();
    let mut r = Registry::process();
    let first = live_owner(&mut r);
    let second = live_owner(&mut r);
    let role = |r: &mut Registry, owner: u64| {
        call(r, json!({"op":"binding_role","owner":owner})).unwrap()["role"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let claim = |r: &mut Registry, owner: u64, rows: &[(u64, &str)]| {
        observed(r, json!({"op":"claim_masters","owner":owner}), &keyed(rows)).unwrap()
    };
    with_store(|s| {
        s.reset_designation();
        Ok(())
    })
    .unwrap();
    // Headless: whoever edits last claims, starting from none and binding its witness.
    assert_eq!(role(&mut r, first), "claim");
    let reply = claim(&mut r, first, &[(a, key), (b, "")]);
    assert_eq!(reply["claimed"], json!(true));
    assert_eq!((holder(), bound(a)), (first, Some(generation)));
    assert_eq!(role(&mut r, first), "owner");
    assert_eq!(role(&mut r, second), "claim");
    assert_eq!(claim(&mut r, second, &[(b, key)])["claimed"], json!(true));
    assert_eq!(
        (holder(), bound(a), bound(b)),
        (second, None, Some(generation))
    );
    // A published document: only it may claim; the current holder keeps the
    // bindings until it does.
    call(&mut r, json!({"op":"designate_document","owner":first})).unwrap();
    assert_eq!(
        (role(&mut r, second), role(&mut r, first)),
        ("other".into(), "claim".into())
    );
    assert_eq!(claim(&mut r, second, &[(a, key)])["claimed"], json!(false));
    assert_eq!((holder(), bound(a)), (second, None), "a candidate claimed");
    assert_eq!(claim(&mut r, first, &[(a, key)])["claimed"], json!(true));
    assert_eq!(
        (holder(), bound(a), bound(b)),
        (first, Some(generation), None)
    );
    // An empty witness claims without publishing: the holder's bindings stay.
    let reply = observed(&mut r, json!({"op":"claim_masters","owner":first}), &[]).unwrap();
    assert_eq!(
        (reply["claimed"].clone(), bound(a)),
        (json!(true), Some(generation))
    );
    // A published document without a registry: nobody claims.
    call(&mut r, json!({"op":"designate_document","owner":0})).unwrap();
    assert_eq!(role(&mut r, second), "other");
    assert_eq!(claim(&mut r, second, &[(b, key)])["claimed"], json!(false));
    // An unknown owner is refused by name; a closed published document leaves none.
    assert_eq!(
        call(
            &mut r,
            json!({"op":"designate_document","owner":0xdead_beef_u64})
        ),
        Err("invalid_owner")
    );
    call(&mut r, json!({"op":"designate_document","owner":second})).unwrap();
    assert_eq!(
        role(&mut r, first),
        "other",
        "a holder that is not published claims"
    );
    call(&mut r, json!({"op":"close","owner":second})).unwrap();
    assert_eq!(role(&mut r, first), "other");
    call(&mut r, json!({"op":"close","owner":first})).unwrap();
    with_store(|s| {
        s.reset_designation();
        s.drop_key(key.as_bytes(), generation)
    })
    .unwrap();
}
