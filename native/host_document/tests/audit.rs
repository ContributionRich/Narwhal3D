// SPDX-License-Identifier: GPL-3.0-or-later
//! Audit: a read-only report of invalid geometry, missing masters and broken block and
//! table references.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::testing::{
    write_audit_fixture, write_fixture, write_structures_fixture,
};
use narwhal_host_document::{AuditKind, Document, Id, MODE_BLOCK_MEMBER};

fn oid(tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[15] = tag;
    Id(b)
}

fn kinds(doc: &Document) -> Vec<(AuditKind, Option<Id>)> {
    doc.audit()
        .unwrap()
        .into_iter()
        .map(|i| (i.kind, i.object))
        .collect()
}

#[test]
fn audit_reports_invalid_geometry_missing_masters_and_broken_blocks_read_only() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("audit");
    let f = s.file("audit.3dm");
    write_audit_fixture(&f).unwrap();
    let doc = Document::open_3dm(&f).unwrap();
    let (revision, undo, modified) = (doc.revision(), doc.undo_count(), doc.is_modified());
    let issues = doc.audit().unwrap();
    assert_eq!(
        issues
            .iter()
            .map(|i| (i.kind.clone(), i.object))
            .collect::<Vec<_>>(),
        [
            (AuditKind::InvalidGeometry, Some(oid(2))),
            (AuditKind::MissingBlockDefinition, Some(oid(3))),
            (AuditKind::BlockCycle, Some(oid(0x20))),
            (AuditKind::BlockCycle, Some(oid(4))),
        ],
        "{issues:#?}"
    );
    assert!(
        issues[0].message.to_lowercase().contains("knot"),
        "openNURBS says why: {}",
        issues[0].message
    );
    assert_eq!(
        (doc.revision(), doc.undo_count(), doc.is_modified()),
        (revision, undo, modified),
        "read-only"
    );
    // a stand-in whose master is missing
    let base = s.file("base.3dm");
    write_fixture(&base).unwrap();
    assert_eq!(
        kinds(&Document::open_3dm(&base).unwrap()),
        [(AuditKind::MissingMaster, Some(oid(5)))]
    );
    // a clean document with blocks, then broken block references
    let st = s.file("st.3dm");
    write_structures_fixture(&st).unwrap();
    let mut doc = Document::open_3dm(&st).unwrap();
    assert!(
        doc.audit().unwrap().is_empty(),
        "{:#?}",
        doc.audit().unwrap()
    );
    let mut tx = doc.begin("Break");
    tx.delete_object(oid(0x10)).unwrap();
    let mut o = tx.document().object(oid(1)).unwrap().clone();
    o.attributes.mode = MODE_BLOCK_MEMBER;
    tx.replace_object(o).unwrap();
    tx.commit();
    let found = kinds(&doc);
    assert!(
        found.contains(&(AuditKind::BrokenBlockMember, None)),
        "{found:?}"
    );
    assert!(
        found.contains(&(AuditKind::OrphanBlockMember, Some(oid(1)))),
        "{found:?}"
    );
}

extern "C" {
    fn narwhal_geometry_core_recipe_replay_v1(
        input: *const u8,
        length: usize,
        flags: u32,
        out: *mut u8,
        capacity: usize,
        detail: *mut u8,
        detail_capacity: usize,
    ) -> i64;
}

#[test]
fn audit_reports_a_master_on_an_object_that_does_not_declare_one() {
    if !require_opennurbs() {
        return;
    }
    if !narwhal_host_document::geometry_core_available() {
        assert!(
            std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_none(),
            "geometry_core required"
        );
        return;
    }
    let recipe = r#"{"kind":"box","dx":4,"dy":5,"dz":6}"#;
    let bytes: std::sync::Arc<[u8]> = unsafe {
        let n = narwhal_geometry_core_recipe_replay_v1(
            recipe.as_ptr(),
            recipe.len(),
            0,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
        );
        let mut b = vec![0u8; n as usize];
        narwhal_geometry_core_recipe_replay_v1(
            recipe.as_ptr(),
            recipe.len(),
            0,
            b.as_mut_ptr(),
            b.len(),
            std::ptr::null_mut(),
            0,
        );
        b.into()
    };
    let mut doc = Document::new().unwrap();
    let layer = doc.layers()[0].id;
    let mut tx = doc.begin("Add");
    let o = tx
        .document()
        .object_from_master(
            narwhal_host_document::Master::measure(bytes).unwrap(),
            layer,
            Some(recipe),
        )
        .unwrap();
    let id = tx.add_object(o).unwrap();
    tx.commit();
    assert!(doc.audit().unwrap().is_empty());
    // master bytes that do not match their SHA-256 never get in: the audit cannot meet them
    let mut bad = doc.object(id).unwrap().clone();
    let mut m = bad.master.clone().unwrap();
    m.sha256[0] ^= 1;
    bad.master = Some(m);
    let mut tx = doc.begin("Corrupt");
    assert!(tx
        .replace_object(bad)
        .unwrap_err()
        .message()
        .contains("SHA-256"));
    drop(tx);
    // the representation tag changed while the master stayed
    let o = doc.object(id).unwrap().clone();
    let relabelled = doc
        .object_with_geometry_user_string(
            &o,
            narwhal_host_document::REPRESENTATION_KEY,
            Some("analytic"),
        )
        .unwrap();
    let mut tx = doc.begin("Relabel");
    tx.replace_object(relabelled).unwrap();
    tx.commit();
    assert_eq!(kinds(&doc), [(AuditKind::InconsistentMaster, Some(id))]);
}
