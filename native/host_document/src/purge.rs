// SPDX-License-Identifier: GPL-3.0-or-later
//! Purge of one table at a time (#67): what "unused" means for each of them.
use crate::{Document, Id, Result, Transaction};
use std::collections::HashSet;

/// A table `Transaction::purge_table` can purge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PurgeTable {
    /// Dimension styles that are not current and that no text, leader, dimension or centre
    /// mark is drawn in (with settings of its own or not). One always stays.
    AnnotationStyles,
    /// Embedded image files no material's texture, render content, background or view of
    /// the document names. Other embedded files stay.
    Bitmaps,
    /// Definitions without an instance, here or in another definition that is used.
    BlockDefinitions,
    /// Groups without any member: hidden, locked and block member objects count.
    Groups,
    /// Patterns no hatch and no section style uses and that are not current.
    HatchPatterns,
    /// Layers with no objects and no sublayers that are not current. One always stays.
    Layers,
    /// Linetypes no object and no layer names.
    Linetypes,
    /// Materials no object and no layer names.
    Materials,
}

/// The image files a texture can name, by extension.
const IMAGES: [&str; 12] = [
    "bmp", "exr", "gif", "hdr", "jpeg", "jpg", "pcx", "png", "tga", "tif", "tiff", "webp",
];

/// A path's file name in lower case: a material may name its embedded image with the folder
/// it came from.
fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or("").to_lowercase()
}

fn is_image(name: &str) -> bool {
    file_name(name)
        .rsplit_once('.')
        .is_some_and(|(_, e)| IMAGES.contains(&e))
}

impl Document {
    /// The dimension styles and the hatch patterns its objects use, block members included.
    /// An annotation that cannot be read is an error: what it uses is unknown.
    fn annotation_uses(&self) -> Result<(HashSet<Id>, HashSet<Id>)> {
        let (mut styles, mut patterns) = (HashSet::new(), HashSet::new());
        for (id, o) in &self.objects {
            let class = o.geometry.class.as_str();
            if !(matches!(class, "ON_Text" | "ON_Leader" | "ON_Hatch")
                || class.starts_with("ON_Dim"))
            {
                continue;
            }
            let info = self.annotation_info(*id)?;
            match info.hatch {
                Some(h) => patterns.insert(h.pattern),
                None => styles.insert(info.dim_style),
            };
        }
        Ok((styles, patterns))
    }
}

impl Transaction<'_> {
    /// Delete what nothing uses in one table ([`PurgeTable`] says what counts as a use).
    /// Returns how many entries went.
    pub fn purge_table(&mut self, table: PurgeTable) -> Result<usize> {
        Ok(match table {
            PurgeTable::BlockDefinitions => self.purge_blocks()?.len(),
            PurgeTable::Layers => self.purge_layers()?.len(),
            PurgeTable::Materials => self.purge_materials()?.len(),
            PurgeTable::Linetypes => self.purge_linetypes()?.len(),
            PurgeTable::Groups => {
                let doc = self.document();
                let used: HashSet<Id> = doc
                    .objects
                    .values()
                    .flat_map(|o| o.attributes.groups.iter().copied())
                    .collect();
                let gone: Vec<Id> = doc
                    .groups()
                    .iter()
                    .map(|g| g.id)
                    .filter(|id| !used.contains(id))
                    .collect();
                for id in &gone {
                    self.delete_group(*id)?;
                }
                gone.len()
            }
            PurgeTable::AnnotationStyles => {
                let doc = self.document();
                let (used, _) = doc.annotation_uses()?;
                let keep = |id: &Id| {
                    used.contains(id)
                        || *id == doc.current_dim_style
                        || doc.held.dim_styles.contains(id)
                };
                let all: Vec<Id> = doc.dim_styles.iter().map(|s| s.id).collect();
                let mut gone: Vec<Id> = all.iter().copied().filter(|id| !keep(id)).collect();
                if gone.len() == all.len() && !gone.is_empty() {
                    gone.remove(0);
                }
                self.change_tables(|t| {
                    t.dim_styles.retain(|s| !gone.contains(&s.id));
                    Ok(())
                })?;
                gone.len()
            }
            PurgeTable::HatchPatterns => {
                let doc = self.document();
                let (_, mut used) = doc.annotation_uses()?;
                used.extend(&doc.held.hatch_patterns);
                let before = doc.hatch_patterns.len();
                self.change_tables(|t| {
                    t.hatch_patterns.retain(|p| used.contains(&p.id));
                    Ok(())
                })?;
                before - self.document().hatch_patterns.len()
            }
            PurgeTable::Bitmaps => {
                let doc = self.document();
                let used: HashSet<String> = doc
                    .materials
                    .iter()
                    .map(|m| file_name(&m.texture))
                    .collect();
                let held = doc.held.embedded.clone();
                let before = doc.embedded.len();
                self.change_tables(|t| {
                    t.embedded.retain(|e| {
                        !is_image(&e.name)
                            || held.contains(&e.name)
                            || used.contains(&file_name(&e.name))
                    });
                    Ok(())
                })?;
                before - self.document().embedded.len()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::PurgeTable;
    use crate::{DimStyle, Document, Id};

    /// A document whose current style is openNURBS' built-in one, not in its table, keeps
    /// one of its own.
    #[test]
    fn one_annotation_style_stays_when_none_is_current() {
        let Ok(mut d) = Document::new() else {
            return; // built without openNURBS
        };
        for name in ["A", "B", "C"] {
            d.dim_styles.push(DimStyle {
                id: Id::new_random(),
                name: name.into(),
                text_height: 1.0,
                arrow_size: 1.0,
                archive: None,
            });
        }
        let mut t = d.begin("Purge");
        assert_eq!(t.purge_table(PurgeTable::AnnotationStyles).unwrap(), 2);
        assert_eq!(t.purge_table(PurgeTable::AnnotationStyles).unwrap(), 0);
        t.commit();
        assert_eq!(d.dim_styles()[0].name, "A");
        assert_eq!(d.dim_styles().len(), 1);
    }
}
