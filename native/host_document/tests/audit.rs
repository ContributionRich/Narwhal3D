// SPDX-License-Identifier: GPL-3.0-or-later
//! Audit: a read-only report of invalid geometry, missing masters and broken block and
//! table references.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::testing::{write_audit_fixture, write_fixture, write_structures_fixture};
use narwhal_host_document::{AuditKind, Document, Id, MODE_BLOCK_MEMBER};

fn oid(tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[15] = tag;
    Id(b)
}

fn kinds(doc: &Document) -> Vec<(AuditKind, Option<Id>)> {
    doc.audit().unwrap().into_iter().map(|i| (i.kind, i.object)).collect()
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
    assert_eq!(issues.iter().map(|i| (i.kind.clone(), i.object)).collect::<Vec<_>>(),
               [(AuditKind::InvalidGeometry, Some(oid(2))), (AuditKind::MissingBlockDefinition, Some(oid(3)))], "{issues:#?}");
    assert!(issues[0].message.to_lowercase().contains("knot"), "openNURBS says why: {}", issues[0].message);
    assert_eq!((doc.revision(), doc.undo_count(), doc.is_modified()), (revision, undo, modified), "read-only");
    // a stand-in whose master is missing
    let base = s.file("base.3dm");
    write_fixture(&base).unwrap();
    assert_eq!(kinds(&Document::open_3dm(&base).unwrap()), [(AuditKind::MissingMaster, Some(oid(5)))]);
    // a clean document with blocks, then broken block references
    let st = s.file("st.3dm");
    write_structures_fixture(&st).unwrap();
    let mut doc = Document::open_3dm(&st).unwrap();
    assert!(doc.audit().unwrap().is_empty(), "{:#?}", doc.audit().unwrap());
    let mut tx = doc.begin("Break");
    tx.delete_object(oid(0x10)).unwrap();
    let mut o = tx.document().object(oid(1)).unwrap().clone();
    o.attributes.mode = MODE_BLOCK_MEMBER;
    tx.replace_object(o).unwrap();
    tx.commit();
    let found = kinds(&doc);
    assert!(found.contains(&(AuditKind::BrokenBlockMember, None)), "{found:?}");
    assert!(found.contains(&(AuditKind::OrphanBlockMember, Some(oid(1)))), "{found:?}");
}
