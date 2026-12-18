// SPDX-License-Identifier: GPL-3.0-or-later
//! Audit: a read-only report of what is wrong in a document. It never edits the document,
//! records nothing in Undo and changes neither the dirty flag nor the selection.
use crate::{ffi, Document, Id, Result, ANALYTIC_MASTER, MODE_BLOCK_MEMBER, REPRESENTATION_KEY};

/// What an audit finding is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuditKind {
    /// openNURBS reports the geometry is not valid (or it cannot be read).
    InvalidGeometry,
    /// The object names an exact OCCT master that is not there: its stand-in is not the
    /// geometry.
    MissingMaster,
    /// A master on an object that does not declare one. (Master bytes that do not match
    /// their SHA-256 never reach a document: `.narwhal` open and every Transaction refuse
    /// them, so the audit has nothing to find there.)
    InconsistentMaster,
    /// A block instance names a definition the document does not hold.
    MissingBlockDefinition,
    /// A block definition lists a member the document does not hold, or one that is not a
    /// block member.
    BrokenBlockMember,
    /// An object marked as a block member that no definition lists.
    OrphanBlockMember,
    /// Block instances that nest into themselves.
    BlockCycle,
}

/// One finding.
#[derive(Clone, Debug, PartialEq)]
pub struct AuditIssue {
    pub kind: AuditKind,
    /// The object (None: a block definition).
    pub object: Option<Id>,
    /// The block definition, when the finding is about one.
    pub block: Option<Id>,
    pub message: String,
}

impl Document {
    /// Audit the document (read-only): invalid geometry, missing or inconsistent masters
    /// and broken block references. Dangling material, linetype or group references are not
    /// checked because they cannot exist: every Transaction refuses them, and openNURBS
    /// resolves a file's component indices through its manifest when reading (an unknown
    /// index reads as none).
    pub fn audit(&self) -> Result<Vec<AuditIssue>> {
        let mut out = Vec::new();
        let mut issue = |kind, object, block, message: String| {
            out.push(AuditIssue {
                kind,
                object,
                block,
                message,
            })
        };
        let listed: std::collections::HashSet<Id> = self
            .blocks
            .iter()
            .flat_map(|b| b.members.iter().copied())
            .collect();
        for id in self.object_ids() {
            let o = &self.objects[id];
            let who = if o.attributes.name.is_empty() {
                id.to_uuid_string()
            } else {
                format!("\"{}\"", o.attributes.name)
            };
            match self
                .geometry_archive(*id)
                .and_then(|b| ffi::geometry_validity(&b))
            {
                Ok(v) if v.first() == Some(&b'0') => {}
                Ok(v) => issue(
                    AuditKind::InvalidGeometry,
                    Some(*id),
                    None,
                    format!(
                        "{who}: {}",
                        String::from_utf8_lossy(&v[1.min(v.len())..]).trim()
                    ),
                ),
                Err(e) => issue(
                    AuditKind::InvalidGeometry,
                    Some(*id),
                    None,
                    format!("{who}: cannot be read: {}", e.message()),
                ),
            }
            let declared = o.geometry.user_string(REPRESENTATION_KEY);
            match (&o.master, declared == Some(ANALYTIC_MASTER)) {
                (None, true) => issue(
                    AuditKind::MissingMaster,
                    Some(*id),
                    None,
                    format!(
                        "{who} names an exact master that is missing; only its stand-in remains"
                    ),
                ),
                (Some(_), false) => issue(
                    AuditKind::InconsistentMaster,
                    Some(*id),
                    None,
                    format!("{who} has an exact master but declares {declared:?}"),
                ),
                _ => {}
            }
            if let Some(i) = &o.geometry.instance {
                if self.block(i.definition).is_none() {
                    issue(AuditKind::MissingBlockDefinition, Some(*id), Some(i.definition),
                        format!("{who} is an instance of block definition {} that the document does not hold", i.definition.to_uuid_string()));
                } else if self.instance_display(*id).is_err() {
                    issue(
                        AuditKind::BlockCycle,
                        Some(*id),
                        Some(i.definition),
                        format!("{who}: its block instances nest into themselves"),
                    );
                }
            }
            if o.attributes.mode == MODE_BLOCK_MEMBER && !listed.contains(id) {
                issue(
                    AuditKind::OrphanBlockMember,
                    Some(*id),
                    None,
                    format!("{who} is marked as a block member but no definition lists it"),
                );
            }
        }
        for b in &self.blocks {
            for m in &b.members {
                match self.objects.get(m) {
                    None => issue(
                        AuditKind::BrokenBlockMember,
                        None,
                        Some(b.id),
                        format!(
                            "block \"{}\" lists member {} that the document does not hold",
                            b.name,
                            m.to_uuid_string()
                        ),
                    ),
                    Some(o) if o.attributes.mode != MODE_BLOCK_MEMBER => issue(
                        AuditKind::BrokenBlockMember,
                        Some(*m),
                        Some(b.id),
                        format!(
                            "block \"{}\" lists {} which is not a block member",
                            b.name,
                            m.to_uuid_string()
                        ),
                    ),
                    _ => {}
                }
            }
        }
        Ok(out)
    }
}
