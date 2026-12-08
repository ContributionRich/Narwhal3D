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
        Arc::ptr_eq(&store.table, &store.snapshots[&handle]),
        "O(1) capture"
    );
    store.drop_key(b"m-a", 0).unwrap();
    assert_eq!(
        store.snapshots[&handle].len(),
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
