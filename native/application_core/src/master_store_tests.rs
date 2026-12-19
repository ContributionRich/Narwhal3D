use super::*;

fn store_with(key: &str, data: &[u8]) -> (Store, u64) {
    let mut store = Store::default();
    let (generation, digest) = store.put(key.as_bytes(), data, b"TopoDS_Solid").unwrap();
    assert_eq!(digest, digest_of(data));
    (store, generation)
}

fn digest_of(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

#[test]
fn put_read_is_exact_and_keys_never_change_meaning() {
    let (mut store, generation) = store_with("m-a", b"exact-bytes");
    assert!(generation > 0);
    assert_eq!(store.read(b"m-a", 0, generation).unwrap(), b"exact-bytes");
    assert_eq!(store.read(b"m-a", 1, 0).unwrap(), b"TopoDS_Solid");
    assert_eq!(store.read(b"m-a", 2, 0), Err(ABSENT));
    // A live key is immutable: a second put must not rebind it.
    assert_eq!(store.put(b"m-a", b"other", b"TopoDS_Shape"), Err(EXISTS));
    assert_eq!(
        store.read(b"m-a", 0, generation + 1),
        Err(GENERATION_MISMATCH)
    );
    let (g2, _) = store.put(b"m-b", b"b", b"TopoDS_Shape").unwrap();
    assert!(g2 > generation, "generations are unique and monotonic");
}

#[test]
fn boundary_rejects_malformed_input() {
    let mut store = Store::default();
    assert_eq!(store.put(b"", b"x", b"T"), Err(INVALID));
    assert_eq!(store.put(b"m a", b"x", b"T"), Err(INVALID));
    assert_eq!(store.put(b"m-a", b"", b"T"), Err(INVALID));
    assert_eq!(store.put(&[b'k'; MAX_KEY + 1], b"x", b"T"), Err(INVALID));
    store.put(b"m-a", b"x", b"T").unwrap();
    assert_eq!(store.set_recipe(b"m-a", 0, b"[1]"), Err(INVALID));
    assert_eq!(store.set_recipe(b"m-a", 0, b"{bad"), Err(INVALID));
    assert_eq!(store.set_recipe(b"m-z", 0, b"{}"), Err(ABSENT));
    assert_eq!(store.read(b"m-a", 9, 0), Err(INVALID));
}

#[test]
fn corrupted_bytes_are_refused_not_returned() {
    let (mut store, generation) = store_with("m-a", b"exact");
    let entry = store.table.get("m-a").unwrap().clone();
    let forged = Entry {
        generation,
        data: Arc::from(&b"exacT"[..]),
        sha256: entry.sha256,
        wrapper: entry.wrapper.clone(),
        recipe: None,
    };
    Arc::make_mut(&mut store.table).insert(Arc::from("m-a"), Arc::new(forged));
    assert_eq!(store.read(b"m-a", 0, 0), Err(CORRUPT));
    assert_eq!(
        store
            .acquire_read_lease_entry(b"m-a", generation, u64::MAX)
            .err(),
        Some(CORRUPT)
    );
    assert_eq!(
        store.acquire_read_lease_entry(b"m-a", 0, u64::MAX).err(),
        Some(INVALID)
    );
    assert_eq!(
        store
            .acquire_read_lease_entry(b"m-a", generation + 1, u64::MAX)
            .err(),
        Some(GENERATION_MISMATCH)
    );
    assert_eq!(
        store
            .acquire_read_lease_entry(b"m-missing", generation, u64::MAX)
            .err(),
        Some(ABSENT)
    );
    assert_eq!(
        store.acquire_read_lease_entry(b"m-a", generation, 4).err(),
        Some(LIMIT)
    );
}

#[test]
fn snapshot_restore_reinstates_exact_entry_and_recipe() {
    let (mut store, generation) = store_with("m-a", b"boolean-result");
    store
        .set_recipe(b"m-a", generation, br#"{"kind":"boolean","op":"union"}"#)
        .unwrap();
    let handle = store.snapshot().unwrap();
    // Later edits: recipe changed, then the key collected entirely.
    store
        .set_recipe(b"m-a", generation, br#"{"kind":"box"}"#)
        .unwrap();
    store.drop_key(b"m-a", generation).unwrap();
    assert_eq!(store.read(b"m-a", 0, 0), Err(ABSENT));
    assert_eq!(store.restore(handle, Some(b"m-a\nm-unknown")).unwrap(), 1);
    assert_eq!(
        store.read(b"m-a", 0, generation).unwrap(),
        b"boolean-result"
    );
    assert_eq!(
        store.read(b"m-a", 2, 0).unwrap(),
        br#"{"kind":"boolean","op":"union"}"#
    );
    // Idempotent: an identical live entry is not counted again.
    assert_eq!(store.restore(handle, None).unwrap(), 0);
    // A recipe-only change is undone without changing the shape generation.
    store.set_recipe(b"m-a", generation, b"").unwrap();
    assert_eq!(store.restore(handle, None).unwrap(), 1);
    assert_eq!(
        store.read(b"m-a", 2, generation).unwrap(),
        br#"{"kind":"boolean","op":"union"}"#
    );
}

#[test]
fn restore_is_all_or_nothing_and_snapshots_are_copy_on_write() {
    let (mut store, _) = store_with("m-a", b"a");
    store.put(b"m-b", b"b", b"T").unwrap();
    let handle = store.snapshot().unwrap();
    assert!(
        Arc::ptr_eq(&store.table, &store.snapshots[&handle].table),
        "O(1) capture"
    );
    store.drop_key(b"m-a", 0).unwrap();
    assert_eq!(
        store.snapshots[&handle].table.len(),
        2,
        "live edits never reach a snapshot"
    );
    assert_eq!(store.restore(handle, Some(b"m-a\nbad key")), Err(INVALID));
    assert_eq!(
        store.read(b"m-a", 0, 0),
        Err(ABSENT),
        "a refused request changed nothing"
    );
    assert_eq!(store.restore(handle + 99, None), Err(ABSENT));
    store.release(handle).unwrap();
    assert_eq!(store.release(handle), Err(ABSENT));
    assert_eq!(store.stats(), (1, 0, 1));
}

#[test]
fn clear_resets_live_entries_but_not_held_snapshots() {
    let (mut store, generation) = store_with("m-a", b"a");
    let handle = store.snapshot().unwrap();
    store.clear();
    assert_eq!(store.stats(), (0, 1, 0));
    assert_eq!(store.read(b"m-a", 0, 0), Err(ABSENT));
    // A rollback value taken before the reset still reinstates its exact entries.
    assert_eq!(store.restore(handle, None).unwrap(), 1);
    assert_eq!(store.read(b"m-a", 0, generation).unwrap(), b"a");
}

const A: ObjectId = [0xA1; 16];
const B: ObjectId = [0xB2; 16];

#[test]
fn objects_bind_to_live_exact_handles_only() {
    let (mut store, generation) = store_with("m-a", b"exact");
    assert_eq!(
        store.bind_object(&A, b"m-a", generation + 1),
        Err(GENERATION_MISMATCH)
    );
    assert_eq!(store.bind_object(&A, b"m-z", generation), Err(ABSENT));
    assert_eq!(store.bind_object(&A, b"m-a", 0), Err(INVALID));
    assert_eq!(
        store.bind_object(&[0; 16], b"m-a", generation),
        Err(INVALID)
    );
    assert_eq!(
        store.bind_object(&A[..15], b"m-a", generation),
        Err(INVALID)
    );
    store.bind_object(&A, b"m-a", generation).unwrap();
    let (key, g) = store.object_master(&A).unwrap();
    assert_eq!((&*key, g), ("m-a", generation));
    assert_eq!(store.object_master(&B), Err(ABSENT));
    // A bound key is never dropped from under its live object.
    assert_eq!(store.drop_key(b"m-a", 0), Err(BOUND));
    store.unbind_object(&A).unwrap();
    assert_eq!(store.unbind_object(&A), Err(ABSENT));
    store.drop_key(b"m-a", 0).unwrap();
}

#[test]
fn a_binding_never_serves_a_missing_or_other_generation_entry() {
    let (mut store, generation) = store_with("m-a", b"exact");
    store.bind_object(&A, b"m-a", generation).unwrap();
    // Forged drift: the entry vanishes behind the binding (a process reset of the
    // table only), or comes back with another generation.
    Arc::make_mut(&mut store.table).clear();
    assert_eq!(store.object_master(&A), Err(ABSENT));
    store.put(b"m-a", b"other", b"T").unwrap();
    assert_eq!(store.object_master(&A), Err(GENERATION_MISMATCH));
}

#[test]
fn a_copy_is_independent_of_its_source() {
    let (mut store, generation) = store_with("m-a", b"original");
    store.bind_object(&A, b"m-a", generation).unwrap();
    store.copy_object(&A, &B).unwrap();
    assert_eq!(store.object_master(&B).unwrap().1, generation);
    // Moving the copy publishes a NEW key and rebinds only the copy.
    let (moved, _) = store.put(b"m-b", b"moved", b"T").unwrap();
    store.bind_object(&B, b"m-b", moved).unwrap();
    let (key, g) = store.object_master(&A).unwrap();
    assert_eq!(
        (&*key, g),
        ("m-a", generation),
        "the source kept its master"
    );
    assert_eq!(store.read(key.as_bytes(), 0, g).unwrap(), b"original");
    assert_eq!(store.read(b"m-b", 0, moved).unwrap(), b"moved");
    // Deleting the source leaves the copy whole.
    store.unbind_object(&A).unwrap();
    store.drop_key(b"m-a", 0).unwrap();
    assert_eq!(store.object_master(&B).unwrap().1, moved);
    assert_eq!(store.copy_object(&A, &B), Err(ABSENT));
}

#[test]
fn undo_redo_restore_object_bindings_with_their_exact_entries() {
    let mut store = Store::default();
    let before_add = store.snapshot().unwrap();
    let (g, _) = store.put(b"m-a", b"boolean", b"T").unwrap();
    store.bind_object(&A, b"m-a", g).unwrap();
    let added = store.snapshot().unwrap();
    // Delete: the object is unbound and its master collected everywhere live.
    store.unbind_object(&A).unwrap();
    store.drop_key(b"m-a", g).unwrap();
    let deleted = store.snapshot().unwrap();
    // Undo the delete: binding AND exact entry come back at the same generation.
    assert_eq!(store.restore_objects(added, &A).unwrap(), 1);
    assert_eq!(store.object_master(&A).unwrap().1, g);
    assert_eq!(store.read(b"m-a", 0, g).unwrap(), b"boolean");
    // Redo the delete, then Undo past the add: the object is unbound both times.
    assert_eq!(store.restore_objects(deleted, &A).unwrap(), 1);
    assert_eq!(store.object_master(&A), Err(ABSENT));
    store.restore_objects(added, &A).unwrap();
    assert_eq!(store.restore_objects(before_add, &A).unwrap(), 1);
    assert_eq!(store.object_master(&A), Err(ABSENT));
    // Identical state changes nothing; a malformed list changes nothing.
    assert_eq!(store.restore_objects(before_add, &A).unwrap(), 0);
    store.restore_objects(added, &A).unwrap();
    let mut list = A.to_vec();
    list.extend_from_slice(&[0; 16]);
    assert_eq!(store.restore_objects(deleted, &list), Err(INVALID));
    assert_eq!(store.restore_objects(deleted, &A[..8]), Err(INVALID));
    assert_eq!(
        store.object_master(&A).unwrap().1,
        g,
        "refused request changed nothing"
    );
    assert_eq!(store.restore_objects(deleted + 99, &A), Err(ABSENT));
}

#[test]
fn whole_rollback_returns_bindings_and_clear_resets_them() {
    let (mut store, g) = store_with("m-a", b"a");
    store.bind_object(&A, b"m-a", g).unwrap();
    let handle = store.snapshot().unwrap();
    assert!(Arc::ptr_eq(
        &store.objects,
        &store.snapshots[&handle].objects
    ));
    let (g2, _) = store.put(b"m-b", b"b", b"T").unwrap();
    store.bind_object(&B, b"m-b", g2).unwrap();
    store.unbind_object(&A).unwrap();
    store.restore(handle, None).unwrap();
    assert_eq!(store.object_master(&A).unwrap().1, g);
    assert_eq!(store.object_master(&B), Err(ABSENT));
    // A key-list restore (proxy keys) never rewrites bindings.
    store.unbind_object(&A).unwrap();
    store.restore(handle, Some(b"m-a")).unwrap();
    assert_eq!(store.object_master(&A), Err(ABSENT));
    store.bind_object(&A, b"m-a", g).unwrap();
    store.clear();
    assert_eq!(store.bound_objects(), 0);
    assert_eq!(store.object_master(&A), Err(ABSENT));
    assert_eq!(store.restore_objects(handle, &A).unwrap(), 1);
    assert_eq!(store.read(b"m-a", 0, g).unwrap(), b"a");
}

#[test]
fn snapshot_equality_sees_entries_recipes_and_bindings() {
    let (mut store, g) = store_with("m-a", b"a");
    let first = store.snapshot().unwrap();
    let same = store.snapshot().unwrap();
    assert_eq!(store.snapshots_equal(first, same), Ok(true));
    store.set_recipe(b"m-a", g, br#"{"kind":"box"}"#).unwrap();
    let recipe = store.snapshot().unwrap();
    assert_eq!(store.snapshots_equal(first, recipe), Ok(false));
    store.set_recipe(b"m-a", g, b"").unwrap();
    let cleared = store.snapshot().unwrap();
    assert_eq!(
        store.snapshots_equal(first, cleared),
        Ok(true),
        "content, not identity"
    );
    store.bind_object(&A, b"m-a", g).unwrap();
    let bound = store.snapshot().unwrap();
    assert_eq!(store.snapshots_equal(first, bound), Ok(false));
    store.unbind_object(&A).unwrap();
    store.put(b"m-b", b"b", b"T").unwrap();
    let grown = store.snapshot().unwrap();
    assert_eq!(store.snapshots_equal(first, grown), Ok(false));
    assert_eq!(store.snapshots_equal(first, grown + 9), Err(ABSENT));
}

#[test]
fn rollback_token_restores_exact_entries_and_bindings_then_rust_frees_it() {
    let (mut store, g) = store_with("m-a", b"exact-a");
    store.bind_object(&A, b"m-a", g).unwrap();
    let token = store.rollback_take().unwrap();
    assert_eq!(store.open_rollbacks(), 1);
    // The command changes the document: a new master, A rebound, the old one collected.
    let (g2, _) = store.put(b"m-b", b"exact-b", b"TopoDS_Solid").unwrap();
    store.bind_object(&A, b"m-b", g2).unwrap();
    store.drop_key(b"m-a", g).unwrap();
    // A failed command rolls back by named keys and objects.
    assert_eq!(store.rollback_restore(token, false, b"m-a", &A), Ok((1, 1)));
    assert_eq!(store.read(b"m-a", 0, g).unwrap(), b"exact-a");
    assert_eq!(store.object_master(&A).unwrap().1, g);
    // A history route never restores or releases a rollback token.
    assert_eq!(store.release(token), Err(ROLLBACK_SCOPE));
    assert!(store.is_rollback(token));
    assert_eq!(
        store.rollback_restore(token, true, b"m-a", &[]),
        Err(INVALID)
    );
    assert_eq!(
        store.rollback_restore(token, false, b"", &A[..15]),
        Err(INVALID)
    );
    assert_eq!(store.rollback_release(token), Ok(1));
    assert_eq!(store.stats().1, 0, "Rust freed the capture");
    assert_eq!(store.rollback_restore(token, true, b"", &[]), Err(ABSENT));
    assert_eq!(store.rollback_release(token), Err(ABSENT));
    // A history snapshot is not a rollback token.
    let held = store.snapshot().unwrap();
    assert_eq!(
        store.rollback_restore(held, true, b"", &[]),
        Err(ROLLBACK_SCOPE)
    );
    assert_eq!(store.rollback_release(held), Err(ABSENT));
}

#[test]
fn rollback_whole_and_scopes_close_their_nested_scopes() {
    let (mut store, g) = store_with("m-a", b"a");
    store.bind_object(&A, b"m-a", g).unwrap();
    let outer = store.rollback_take().unwrap();
    store.unbind_object(&A).unwrap();
    store.drop_key(b"m-a", g).unwrap();
    let inner = store.rollback_take().unwrap();
    let leaked = store.rollback_take().unwrap();
    store.put(b"m-c", b"c", b"T").unwrap();
    assert_eq!(store.rollback_restore(outer, true, b"", &[]), Ok((1, 0)));
    assert_eq!(
        store.object_master(&A).unwrap().1,
        g,
        "whole restores bindings"
    );
    // Closing `inner` frees `leaked` too (never released by the host), not `outer`.
    assert_eq!(store.rollback_release(inner), Ok(2));
    assert!(store.is_rollback(outer) && !store.is_rollback(leaked));
    assert_eq!(store.rollback_restore(leaked, true, b"", &[]), Err(ABSENT));
    assert_eq!(store.rollback_release(outer), Ok(1));
    assert_eq!((store.open_rollbacks(), store.stats().1), (0, 0));
}

#[test]
fn rollback_scopes_are_bounded() {
    let mut store = Store::default();
    for _ in 0..MAX_ROLLBACKS {
        store.rollback_take().unwrap();
    }
    assert_eq!(store.rollback_take(), Err(LIMIT));
}

#[test]
fn only_the_binding_owner_derives_bindings_and_ids_parse_exactly() {
    let (mut store, generation) = store_with("m-a", b"exact");
    let (g2, _) = store.put(b"m-b", b"other", b"TopoDS_Solid").unwrap();
    let one = object_id_of("00000000-0000-0000-0000-000000000001").unwrap();
    let two = object_id_of("ffffffff-0000-0000-0000-0000000000a2").unwrap();
    assert_eq!(two[0], 0xff);
    assert_eq!(two[15], 0xa2);
    let handle =
        |s: &Store, id: ObjectId| s.object_master(&id).ok().map(|(k, g)| (k.to_string(), g));
    let rows = [(one, "m-a"), (two, "m-a")];
    assert_eq!(
        store.document_published(7, &rows, &[]),
        Ok((0, 0)),
        "no owner named yet"
    );
    store.set_binding_owner(7);
    assert_eq!(
        store.document_published(8, &rows, &[]),
        Ok((0, 0)),
        "another owner"
    );
    assert_eq!(store.document_published(0, &rows, &[]), Ok((0, 0)));
    assert_eq!(store.document_published(7, &rows, &[]), Ok((2, 0)));
    assert_eq!(handle(&store, one), Some(("m-a".into(), generation)));
    // Republishing the same witness changes nothing (and copies nothing).
    let before = store.snapshot().unwrap();
    assert_eq!(store.document_published(7, &rows, &[]), Ok((0, 0)));
    let after = store.snapshot().unwrap();
    assert!(store.snapshots_equal(before, after).unwrap());
    // An in-place edit names a NEW key: rebinds to its live generation.
    assert_eq!(
        store.document_published(7, &[(one, "m-b")], &[]),
        Ok((1, 0))
    );
    assert_eq!(handle(&store, one), Some(("m-b".into(), g2)));
    // No key, or a key that is not live: unbound, never a guessed handle.
    assert_eq!(
        store.document_published(7, &[(one, ""), (two, "m-gone")], &[]),
        Ok((0, 2))
    );
    assert_eq!(handle(&store, one), None);
    assert_eq!(handle(&store, two), None);
    // Absent objects unbind; duplicates count once.
    store.document_published(7, &rows, &[]).unwrap();
    assert_eq!(store.document_published(7, &[], &[one, one]), Ok((0, 1)));
    assert_eq!(handle(&store, one), None);
    assert!(handle(&store, two).is_some());
    store.registry_owner_closed(8);
    assert_eq!(
        store.document_published(7, &[], &[two]),
        Ok((0, 1)),
        "only its own close"
    );
    // Re-naming the same owner keeps its bindings; another owner starts from none.
    store.document_published(7, &rows, &[]).unwrap();
    store.set_binding_owner(7);
    assert!(
        handle(&store, one).is_some(),
        "re-claiming dropped the bindings"
    );
    store.set_binding_owner(9);
    assert_eq!(
        (handle(&store, one), handle(&store, two)),
        (None, None),
        "another document kept them"
    );
    store.set_binding_owner(7);
    store.document_published(7, &rows, &[]).unwrap();
    store.registry_owner_closed(7);
    assert_eq!(
        handle(&store, one),
        None,
        "a closed holder's bindings outlived it"
    );
    assert_eq!(
        store.document_published(7, &rows, &[]),
        Ok((0, 0)),
        "closed owner"
    );
    for bad in [
        "",
        "00000000-0000-0000-0000-000000000000",
        "0000000000000000000000000000000001",
        "00000000-0000-0000-0000-00000000000g",
        "00000000+0000-0000-0000-000000000001",
    ] {
        assert_eq!(object_id_of(bad), None, "{bad}");
    }
}

#[test]
fn rollback_bindings_returns_every_live_binding_natively() {
    // A1 slice 3b: no host object list -- the live table is the active domain.
    let (mut store, g) = store_with("m-a", b"exact-a");
    store.bind_object(&A, b"m-a", g).unwrap();
    let token = store.rollback_take().unwrap();
    // The command rebinds A to a new master, binds B, and m-a is collected.
    let (g2, _) = store.put(b"m-b", b"b", b"T").unwrap();
    store.bind_object(&A, b"m-b", g2).unwrap();
    store.bind_object(&B, b"m-b", g2).unwrap();
    store.drop_key(b"m-a", g).unwrap();
    assert_eq!(store.rollback_bindings(token).unwrap(), 2);
    assert_eq!(store.object_master(&A).unwrap().1, g);
    assert_eq!(store.read(b"m-a", 0, g).unwrap(), b"exact-a");
    assert_eq!(store.object_master(&B), Err(ABSENT));
    assert_eq!(store.rollback_bindings(token).unwrap(), 0, "idempotent");
    // A history capture is not a rollback scope; an unknown token is absent.
    let snap = store.snapshot().unwrap();
    assert_eq!(store.rollback_bindings(snap), Err(ROLLBACK_SCOPE));
    assert_eq!(store.rollback_bindings(snap + 999), Err(ABSENT));
}

/// A1 step 5: a closed published document leaves none, so a later owner that reuses
/// its handle (a test registry numbers from 1 again) never inherits the claim.
#[test]
fn a_closed_published_document_leaves_no_document_that_may_claim() {
    let mut store = Store::default();
    assert_eq!(store.binding_role(7), BindingRole::Claim, "headless claims");
    assert_eq!(
        (store.binding_role(0), store.claim_bindings(0)),
        (BindingRole::Other, false),
        "no registry owner ever holds the bindings"
    );
    store.designate_document(7);
    assert_eq!(store.binding_role(8), BindingRole::Other);
    assert!(store.claim_bindings(7));
    assert_eq!(store.binding_role(7), BindingRole::Owner);
    store.registry_owner_closed(8);
    assert_eq!(
        store.binding_role(7),
        BindingRole::Owner,
        "only its own close"
    );
    store.registry_owner_closed(7);
    assert_eq!(
        (store.binding_role(7), store.claim_bindings(7)),
        (BindingRole::Other, false),
        "a reused handle inherited the closed document's claim"
    );
    assert_eq!(store.binding_owner(), 0);
}

#[test]
fn prepare_private_binding_candidate_pins_without_mutating_active_bindings() {
    let (mut store, g_old) = store_with("old", &[7]);
    let (g_new, _) = store.put(b"new", &[8], b"TopoDS_Solid").unwrap();
    store
        .set_recipe(b"new", g_new, br#"{"candidate":1}"#)
        .unwrap();
    store.bind_object(&A, b"old", g_old).unwrap();

    // Empty slice produces an empty candidate even though Store.objects has A -> old.
    let empty_pins = store
        .prepare_private_binding_candidate(&[], u64::MAX)
        .unwrap();
    assert!(empty_pins.is_empty());

    // Valid candidate pins A -> new without changing active Store.objects A -> old.
    let pins = store
        .prepare_private_binding_candidate(&[(A, b"new", g_new)], u64::MAX)
        .unwrap();
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0].object, A);
    assert_eq!(&*pins[0].key, "new");
    assert_eq!(pins[0].generation, g_new);
    assert_eq!(&*pins[0].data, &[8]);
    assert_eq!(pins[0].recipe.as_deref(), Some(r#"{"candidate":1}"#));
    assert_eq!(store.object_master(&A).unwrap().1, g_old);

    // Source key drop leaves the pinned Arc<Entry> intact.
    store.drop_key(b"new", g_new).unwrap();
    assert_eq!(store.read(b"new", 0, g_new), Err(ABSENT));
    assert_eq!(&*pins[0].data, &[8]);

    // Refusals: wrong generation, missing key, nil UUID, duplicate UUID, zero generation, invalid key.
    assert_eq!(
        store
            .prepare_private_binding_candidate(&[(A, b"old", g_old + 1)], u64::MAX)
            .err(),
        Some(GENERATION_MISMATCH)
    );
    assert_eq!(
        store
            .prepare_private_binding_candidate(&[(A, b"missing", 1)], u64::MAX)
            .err(),
        Some(ABSENT)
    );
    assert_eq!(
        store
            .prepare_private_binding_candidate(&[([0; 16], b"old", g_old)], u64::MAX)
            .err(),
        Some(INVALID)
    );
    assert_eq!(
        store
            .prepare_private_binding_candidate(&[(A, b"old", g_old), (A, b"old", g_old)], u64::MAX)
            .err(),
        Some(INVALID)
    );
    assert_eq!(
        store
            .prepare_private_binding_candidate(&[(A, b"old", 0)], u64::MAX)
            .err(),
        Some(INVALID)
    );
    assert_eq!(
        store
            .prepare_private_binding_candidate(&[(A, b"bad key", g_old)], u64::MAX)
            .err(),
        Some(INVALID)
    );

    // Active binding remains A -> old throughout.
    let (active_key, active_gen) = store.object_master(&A).unwrap();
    assert_eq!((&*active_key, active_gen), ("old", g_old));
    assert_eq!(store.read(b"old", 0, g_old).unwrap(), &[7]);

    // Corrupted entry SHA-256 is refused cleanly.
    let old_entry = store.table.get("old").unwrap().clone();
    let forged = Entry {
        generation: g_old,
        data: Arc::from(&[9u8][..]),
        sha256: old_entry.sha256,
        wrapper: old_entry.wrapper.clone(),
        recipe: None,
    };
    Arc::make_mut(&mut store.table).insert(Arc::from("old"), Arc::new(forged));
    assert_eq!(
        store
            .prepare_private_binding_candidate(&[(A, b"old", g_old)], u64::MAX)
            .err(),
        Some(CORRUPT)
    );

    // Budget is enforced before hashing: shared-master candidate exceeding max_pinned_bytes returns LIMIT
    // even if an entry's SHA-256 would otherwise fail or succeed.
    assert_eq!(
        store
            .prepare_private_binding_candidate(&[(A, b"old", g_old), (B, b"old", g_old)], 1)
            .err(),
        Some(LIMIT)
    );
}
