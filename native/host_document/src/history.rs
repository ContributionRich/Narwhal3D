// SPDX-License-Identifier: GPL-3.0-or-later
//! ONE Undo/Redo history. A transaction is one command: its changes apply to the document
//! as they are made (so a command sees its own edits), commit pushes exactly one record
//! (none when nothing changed) and clears Redo; cancel -- or dropping the transaction --
//! reverts every change in reverse order and records nothing.
use crate::{Document, Error, Group, Id, Layer, Object, Result, MODE_BLOCK_MEMBER};

#[derive(Clone, Debug)]
pub(crate) enum Change {
    /// `before`: the object and its position in document order.
    Object { id: Id, before: Option<(usize, Object)>, after: Option<(usize, Object)> },
    Layer { before: Option<(usize, Layer)>, after: Option<(usize, Layer)> },
    Group { before: Option<(usize, Group)>, after: Option<(usize, Group)> },
}

/// One Undo record: one command.
#[derive(Clone, Debug)]
pub struct Record {
    pub name: String,
    pub(crate) changes: Vec<Change>,
}

pub(crate) struct History {
    undo: Vec<Record>,
    redo: Vec<Record>,
    limit: usize,
}

impl History {
    pub fn new(limit: usize) -> Self {
        Self { undo: Vec::new(), redo: Vec::new(), limit: limit.max(1) }
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn undo_name(&self) -> Option<&str> {
        self.undo.last().map(|r| r.name.as_str())
    }
    pub fn redo_name(&self) -> Option<&str> {
        self.redo.last().map(|r| r.name.as_str())
    }
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit.max(1);
        self.trim();
    }
    fn trim(&mut self) {
        if self.undo.len() > self.limit {
            let excess = self.undo.len() - self.limit;
            self.undo.drain(..excess);
        }
    }
    fn push(&mut self, record: Record) {
        self.undo.push(record);
        self.redo.clear();
        self.trim();
    }
}

/// Apply one side of a change (`forward`: before -> after).
fn apply(doc: &mut Document, change: &Change, forward: bool) {
    doc.revision += 1;
    doc.modified = true;
    match change {
        Change::Object { id, before, after } => {
            let (from, to) = if forward { (before, after) } else { (after, before) };
            if from.is_some() {
                doc.objects.remove(id);
                doc.order.retain(|x| x != id);
            }
            match to {
                Some((at, object)) => {
                    doc.order.insert((*at).min(doc.order.len()), *id);
                    doc.objects.insert(*id, object.clone());
                }
                None => {
                    doc.selection.remove(id);
                }
            }
            doc.changed.insert(*id);
        }
        Change::Layer { before, after } => {
            let (from, to) = if forward { (before, after) } else { (after, before) };
            let id = from.as_ref().or(to.as_ref()).map(|(_, l)| l.id).unwrap_or_default();
            if from.is_some() {
                doc.layers.retain(|l| l.id != id);
            }
            if let Some((at, layer)) = to {
                doc.layers.insert((*at).min(doc.layers.len()), layer.clone());
            }
            doc.changed.insert(id);
        }
        Change::Group { before, after } => {
            let (from, to) = if forward { (before, after) } else { (after, before) };
            let id = from.as_ref().or(to.as_ref()).map(|(_, g)| g.id).unwrap_or_default();
            if from.is_some() {
                doc.groups.retain(|g| g.id != id);
            }
            if let Some((at, group)) = to {
                doc.groups.insert((*at).min(doc.groups.len()), group.clone());
            }
            doc.changed.insert(id);
        }
    }
}

pub(crate) fn undo(doc: &mut Document) -> Result<String> {
    let record = doc.history.undo.pop().ok_or_else(|| Error::new("nothing to undo"))?;
    for change in record.changes.iter().rev() {
        apply(doc, change, false);
    }
    let name = record.name.clone();
    doc.history.redo.push(record);
    Ok(name)
}

pub(crate) fn redo(doc: &mut Document) -> Result<String> {
    let record = doc.history.redo.pop().ok_or_else(|| Error::new("nothing to redo"))?;
    for change in &record.changes {
        apply(doc, change, true);
    }
    let name = record.name.clone();
    doc.history.undo.push(record);
    Ok(name)
}

/// One command's changes. Commit with [`Transaction::commit`]; dropping cancels.
pub struct Transaction<'a> {
    doc: &'a mut Document,
    name: String,
    changes: Vec<Change>,
    finished: bool,
    modified_before: bool,
}

impl<'a> Transaction<'a> {
    pub(crate) fn new(doc: &'a mut Document, name: &str) -> Self {
        let modified_before = doc.modified;
        Self { doc, name: name.to_owned(), changes: Vec::new(), finished: false, modified_before }
    }

    /// The document as this command has changed it so far.
    pub fn document(&self) -> &Document {
        self.doc
    }

    fn record(&mut self, change: Change) {
        apply(self.doc, &change, true);
        self.changes.push(change);
    }

    fn check_object(&self, object: &Object) -> Result<()> {
        if self.doc.layer(object.attributes.layer).is_none() {
            return Err(Error::new("the object names a layer the document does not hold"));
        }
        if let Some(g) = object.attributes.groups.iter().find(|g| self.doc.group(**g).is_none()) {
            return Err(Error::new(format!("the object names group {g:?}, which the document does not hold")));
        }
        let m = object.attributes.material;
        if m != Id::NIL && !self.doc.materials.iter().any(|x| x.id == m) {
            return Err(Error::new("the object names a material the document does not hold"));
        }
        if let Some(i) = &object.geometry.instance {
            if self.doc.block(i.definition).is_none() {
                return Err(Error::new("the instance names a block definition the document does not hold"));
            }
        }
        if let Some(m) = &object.master {
            if crate::narwhal::sha256(&m.bintools) != m.sha256 {
                return Err(Error::new("a master's SHA-256 does not match its bytes"));
            }
        }
        Ok(())
    }

    /// Master bytes stay resolvable for `native_master_ref` recipes, Undo included.
    fn remember(&mut self, object: &Object) {
        if let Some(m) = &object.master {
            self.doc.ref_bytes.insert(crate::narwhal::hex(&m.sha256), m.bintools.clone());
        }
    }

    /// Add a new object at the end of the document.
    pub fn add_object(&mut self, object: Object) -> Result<Id> {
        if self.doc.objects.contains_key(&object.id) || object.id == Id::NIL {
            return Err(Error::new("an object with that id already exists"));
        }
        self.check_object(&object)?;
        self.remember(&object);
        let id = object.id;
        let at = self.doc.order.len();
        self.record(Change::Object { id, before: None, after: Some((at, object)) });
        Ok(id)
    }

    /// Replace an object (same id, same place in document order).
    pub fn replace_object(&mut self, object: Object) -> Result<()> {
        let id = object.id;
        let at = self.doc.order.iter().position(|x| *x == id).ok_or_else(|| Error::new("no such object"))?;
        self.check_object(&object)?;
        self.remember(&object);
        let before = self.doc.objects[&id].clone();
        if before == object {
            return Ok(());
        }
        self.record(Change::Object { id, before: Some((at, before)), after: Some((at, object)) });
        Ok(())
    }

    pub fn delete_object(&mut self, id: Id) -> Result<()> {
        let at = self.doc.order.iter().position(|x| *x == id).ok_or_else(|| Error::new("no such object"))?;
        let before = self.doc.objects[&id].clone();
        self.record(Change::Object { id, before: Some((at, before)), after: None });
        Ok(())
    }

    pub fn add_layer(&mut self, layer: Layer) -> Result<Id> {
        if layer.id == Id::NIL || self.doc.layer(layer.id).is_some() {
            return Err(Error::new("a layer with that id already exists"));
        }
        if layer.parent != Id::NIL && self.doc.layer(layer.parent).is_none() {
            return Err(Error::new("the parent layer does not exist"));
        }
        let id = layer.id;
        let at = self.doc.layers.len();
        self.record(Change::Layer { before: None, after: Some((at, layer)) });
        Ok(id)
    }

    pub fn set_layer(&mut self, layer: Layer) -> Result<()> {
        let at = self.doc.layers.iter().position(|l| l.id == layer.id).ok_or_else(|| Error::new("no such layer"))?;
        if layer.parent == layer.id || (layer.parent != Id::NIL && self.doc.layer(layer.parent).is_none()) {
            return Err(Error::new("invalid parent layer"));
        }
        let before = self.doc.layers[at].clone();
        if before == layer {
            return Ok(());
        }
        self.record(Change::Layer { before: Some((at, before)), after: Some((at, layer)) });
        Ok(())
    }

    /// Delete a layer. Refused (by name) while any object is on it, while it has child
    /// layers, when it is the document's current layer or its last layer.
    pub fn delete_layer(&mut self, id: Id) -> Result<()> {
        let at = self.doc.layers.iter().position(|l| l.id == id).ok_or_else(|| Error::new("no such layer"))?;
        let name = &self.doc.layers[at].name;
        if self.doc.layers.len() == 1 {
            return Err(Error::new("refused: a document keeps at least one layer"));
        }
        let held = self.doc.objects.values().filter(|o| o.attributes.layer == id).count();
        if held > 0 {
            return Err(Error::new(format!("refused: layer \"{name}\" still holds {held} object(s)")));
        }
        if self.doc.layers.iter().any(|l| l.parent == id) {
            return Err(Error::new(format!("refused: layer \"{name}\" has child layers")));
        }
        if self.doc.current_layer == id {
            return Err(Error::new(format!("refused: layer \"{name}\" is the current layer")));
        }
        let before = self.doc.layers[at].clone();
        self.record(Change::Layer { before: Some((at, before)), after: None });
        Ok(())
    }

    /// Add a group (membership is set on objects' attributes).
    pub fn add_group(&mut self, name: &str) -> Result<Id> {
        let id = Id::new_random();
        let at = self.doc.groups.len();
        self.record(Change::Group { before: None, after: Some((at, Group { id, name: name.to_owned() })) });
        Ok(id)
    }

    pub fn rename_group(&mut self, id: Id, name: &str) -> Result<()> {
        let at = self.doc.groups.iter().position(|g| g.id == id).ok_or_else(|| Error::new("no such group"))?;
        let before = self.doc.groups[at].clone();
        if before.name == name {
            return Ok(());
        }
        let after = Group { id, name: name.to_owned() };
        self.record(Change::Group { before: Some((at, before)), after: Some((at, after)) });
        Ok(())
    }

    /// Delete a group. Refused while any object (block members included) is in it:
    /// ungroup first, in the same transaction.
    pub fn delete_group(&mut self, id: Id) -> Result<()> {
        let at = self.doc.groups.iter().position(|g| g.id == id).ok_or_else(|| Error::new("no such group"))?;
        let held = self.doc.objects.values().filter(|o| o.attributes.groups.contains(&id)).count();
        if held > 0 {
            return Err(Error::new(format!("refused: group \"{}\" still holds {held} object(s)", self.doc.groups[at].name)));
        }
        let before = self.doc.groups[at].clone();
        self.record(Change::Group { before: Some((at, before)), after: None });
        Ok(())
    }

    /// Explode a block instance one level (as Rhino's Explode): each definition member,
    /// moved by the instance placement, becomes a new object on its own layer with the
    /// member's attributes (mode normal, a colour/material "by parent" taking the
    /// instance's). The instance is deleted. Returns the new objects' ids.
    pub fn explode(&mut self, id: Id) -> Result<Vec<Id>> {
        let instance = self.doc.object(id).ok_or_else(|| Error::new("no such object"))?.clone();
        let placement = instance.geometry.instance.clone().ok_or_else(|| Error::new("not a block instance"))?;
        let block = self.doc.block(placement.definition).ok_or_else(|| Error::new("the block definition is missing"))?.clone();
        let mut made = Vec::new();
        for member in &block.members {
            let mut piece = self.doc.transformed_object(*member, &placement.xform)?;
            let copy = self.doc.duplicate_from(&piece)?;
            piece = copy;
            if piece.attributes.mode == MODE_BLOCK_MEMBER {
                piece.attributes.mode = crate::MODE_NORMAL;
            }
            if piece.attributes.color_source == crate::SOURCE_PARENT {
                piece.attributes.color_source = instance.attributes.color_source;
                piece.attributes.color = instance.attributes.color;
            }
            if piece.attributes.material_source == crate::SOURCE_PARENT {
                piece.attributes.material_source = instance.attributes.material_source;
                piece.attributes.material = instance.attributes.material;
            }
            made.push(self.add_object(piece)?);
        }
        self.delete_object(id)?;
        Ok(made)
    }

    /// Commit: one Undo record, or none when nothing changed. Returns whether one was made.
    pub fn commit(mut self) -> bool {
        self.finished = true;
        let changes = std::mem::take(&mut self.changes);
        if changes.is_empty() {
            return false;
        }
        let name = std::mem::take(&mut self.name);
        self.doc.history.push(Record { name, changes });
        true
    }

    /// Cancel: every change reverted, nothing recorded.
    pub fn cancel(mut self) {
        self.rollback();
    }

    fn rollback(&mut self) {
        self.finished = true;
        let changes = std::mem::take(&mut self.changes);
        for change in changes.iter().rev() {
            apply(self.doc, change, false);
        }
        self.doc.modified = self.modified_before;
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.rollback();
        }
    }
}
