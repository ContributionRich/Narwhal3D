// SPDX-License-Identifier: GPL-3.0-or-later
//! ONE Undo/Redo history. A transaction is one command: its changes apply to the document
//! as they are made (so a command sees its own edits), commit pushes exactly one record
//! (none when nothing changed) and clears Redo; cancel -- or dropping the transaction --
//! reverts every change in reverse order and records nothing.
use crate::{
    Color, DimStyle, Document, Error, Group, Id, Layer, Linetype, Material, NamedCPlane, NamedView,
    Object, Result, Tables, MODE_BLOCK_MEMBER,
};

#[derive(Clone, Debug)]
pub(crate) enum Change {
    /// `before`: the object and its position in document order.
    Object {
        id: Id,
        before: Option<(usize, Box<Object>)>,
        after: Option<(usize, Box<Object>)>,
    },
    Layer {
        before: Option<(usize, Layer)>,
        after: Option<(usize, Layer)>,
    },
    Group {
        before: Option<(usize, Group)>,
        after: Option<(usize, Group)>,
    },
    /// Units, tolerance, document user text, named construction planes and views, materials.
    Tables {
        before: Box<Tables>,
        after: Box<Tables>,
    },
}

/// Undo records then Redo records, each (edit-state ID, name) (`Document::history_steps`).
pub type HistorySteps<'a> = (Vec<(u64, &'a str)>, Vec<(u64, &'a str)>);

/// One Undo record: one command.
#[derive(Clone, Debug)]
pub struct Record {
    pub name: String,
    pub(crate) changes: Vec<Change>,
    /// The edit state this record produces (unique per document; see [`History::state`]).
    pub(crate) state: u64,
}

/// OURS: default conservative retained-history budget, 256 MiB.
pub const DEFAULT_UNDO_BYTES: usize = 256 * 1024 * 1024;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryUsage {
    pub undo: usize,
    pub redo: usize,
    pub retained_bytes: usize,
    pub budget_bytes: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PurgeNotice {
    pub purged_steps: usize,
    pub remaining: HistoryUsage,
}
pub(crate) struct History {
    undo: Vec<Record>,
    redo: Vec<Record>,
    limit: usize,
    budget: usize,
    purged: usize,
    /// The last state handed out.
    issued: u64,
    /// The state with nothing left to undo (0, or the newest record trimmed away).
    floor: u64,
}

impl History {
    pub fn new(limit: usize) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            limit: limit.max(1),
            budget: DEFAULT_UNDO_BYTES,
            purged: 0,
            issued: 0,
            floor: 0,
        }
    }
    /// The document's edit state: the newest record still undoable, so Undo back to a
    /// saved point returns that point's state and a new edit after Undo makes a new one.
    pub fn state(&self) -> u64 {
        self.undo.last().map_or(self.floor, |r| r.state)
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
    /// Undo records oldest first, then Redo records in the order Redo applies them, each as
    /// (edit state it produces, name).
    pub fn steps(&self) -> HistorySteps<'_> {
        fn row(r: &Record) -> (u64, &str) {
            (r.state, r.name.as_str())
        }
        (
            self.undo.iter().map(row).collect(),
            self.redo.iter().rev().map(row).collect(),
        )
    }
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }
    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }
    /// Drops every Undo and Redo record (ClearUndo); the document and its edit state are
    /// unchanged. Returns how many of each were dropped.
    pub fn clear(&mut self) -> (usize, usize) {
        let n = (self.undo.len(), self.redo.len());
        self.floor = self.state();
        self.undo.clear();
        self.redo.clear();
        n
    }
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit.max(1);
        self.trim();
    }
    pub fn usage(&self) -> HistoryUsage {
        HistoryUsage {
            undo: self.undo.len(),
            redo: self.redo.len(),
            retained_bytes: self
                .undo
                .iter()
                .chain(&self.redo)
                .map(Record::memory_bytes)
                .sum(),
            budget_bytes: self.budget,
        }
    }
    pub fn take_notice(&mut self) -> Option<PurgeNotice> {
        let n = std::mem::take(&mut self.purged);
        (n > 0).then(|| PurgeNotice {
            purged_steps: n,
            remaining: self.usage(),
        })
    }
    pub fn set_budget(&mut self, bytes: usize) {
        self.budget = bytes;
        self.trim();
    }
    fn trim(&mut self) {
        while self.undo.len() > self.limit || self.usage().retained_bytes > self.budget {
            if !self.undo.is_empty() {
                self.floor = self.undo.remove(0).state;
            } else if !self.redo.is_empty() {
                // Farthest future first: retain a contiguous immediately-redoable prefix.
                self.redo.remove(0);
            } else {
                break;
            }
            self.purged += 1;
        }
        self.undo.shrink_to_fit();
        self.redo.shrink_to_fit();
    }
    fn push(&mut self, mut record: Record) {
        self.issued += 1;
        record.state = self.issued;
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
            let (from, to) = if forward {
                (before, after)
            } else {
                (after, before)
            };
            if from.is_some() {
                doc.objects.remove(id);
                doc.order.retain(|x| x != id);
            }
            match to {
                Some((at, object)) => {
                    doc.order.insert((*at).min(doc.order.len()), *id);
                    doc.objects.insert(*id, (**object).clone());
                }
                None => {
                    doc.selection.remove(id);
                }
            }
            doc.changed.insert(*id);
        }
        Change::Layer { before, after } => {
            let (from, to) = if forward {
                (before, after)
            } else {
                (after, before)
            };
            let id = from
                .as_ref()
                .or(to.as_ref())
                .map(|(_, l)| l.id)
                .unwrap_or_default();
            if from.is_some() {
                doc.layers.retain(|l| l.id != id);
            }
            if let Some((at, layer)) = to {
                doc.layers
                    .insert((*at).min(doc.layers.len()), layer.clone());
            }
            doc.changed.insert(id);
        }
        Change::Group { before, after } => {
            let (from, to) = if forward {
                (before, after)
            } else {
                (after, before)
            };
            let id = from
                .as_ref()
                .or(to.as_ref())
                .map(|(_, g)| g.id)
                .unwrap_or_default();
            if from.is_some() {
                doc.groups.retain(|g| g.id != id);
            }
            if let Some((at, group)) = to {
                doc.groups
                    .insert((*at).min(doc.groups.len()), group.clone());
            }
            doc.changed.insert(id);
        }
        Change::Tables { before, after } => doc.set_tables(if forward { after } else { before }),
    }
}

pub(crate) fn undo(doc: &mut Document) -> Result<String> {
    let record = doc
        .history
        .undo
        .pop()
        .ok_or_else(|| Error::new("nothing to undo"))?;
    for change in record.changes.iter().rev() {
        apply(doc, change, false);
    }
    let name = record.name.clone();
    doc.history.redo.push(record);
    doc.modified = doc.saved_state != Some(doc.history.state());
    Ok(name)
}

pub(crate) fn redo(doc: &mut Document) -> Result<String> {
    let record = doc
        .history
        .redo
        .pop()
        .ok_or_else(|| Error::new("nothing to redo"))?;
    for change in &record.changes {
        apply(doc, change, true);
    }
    let name = record.name.clone();
    doc.history.undo.push(record);
    doc.modified = doc.saved_state != Some(doc.history.state());
    Ok(name)
}

/// An asset file read and placed OFF the UI thread (Library drop): the opened file with
/// every object moved by the placement, its exact masters transformed and freshly
/// measured by OCCT exactly as `transformed_object` moves them in the document. Insert it
/// with [`Transaction::insert_prepared`] for ONE Undo step.
pub struct PreparedInsert {
    other: Document,
    doc_units: u32,
    /// How many objects it inserts.
    pub count: usize,
}

impl PreparedInsert {
    /// The placed objects as they will be inserted (read-only: a worker tessellates their
    /// display ahead of the commit).
    pub fn document(&self) -> &Document {
        &self.other
    }
}

impl Document {
    /// Read `path` (.3dm/.narwhal) and place it for a document in `doc_units` whose masters
    /// encode at `format`: the file's objects' exact placement bounds (scaled from the
    /// file's units), `placement(base)` for the box's bottom-centre `base`, times the unit
    /// scale, applied to every object the insert makes (block members ride in their
    /// definitions; an instance moves as [`Self::transformed_object`] moves it).
    pub fn prepare_placed_insert(
        path: &std::path::Path,
        doc_units: u32,
        format: u32,
        placement: impl Fn([f64; 3]) -> [f64; 16],
    ) -> Result<PreparedInsert> {
        let mut other = crate::io::open_any(path)?;
        if other.object_ids().is_empty() {
            return Err(Error::new("refused: the file holds no objects to insert"));
        }
        // the objects an insert makes (block members ride inside their definitions)
        let ids: Vec<Id> = other
            .object_ids()
            .iter()
            .copied()
            .filter(|id| {
                other
                    .object(*id)
                    .is_some_and(|o| o.attributes.mode != MODE_BLOCK_MEMBER)
            })
            .collect();
        if ids.is_empty() {
            return Err(Error::new(
                "refused: the file holds only block definitions, no objects to insert",
            ));
        }
        let from = other.units().0;
        let factor = if from == doc_units {
            1.0
        } else {
            Document::unit_scale(from, doc_units)?
        };
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for id in &ids {
            if let Ok(b) = other.placement_bounds(*id) {
                for k in 0..3 {
                    lo[k] = lo[k].min(b[k]);
                    hi[k] = hi[k].max(b[k + 3]);
                }
            }
        }
        let base = if lo[0].is_finite() {
            [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, lo[2]]
        } else {
            [0.0; 3]
        };
        let mut m = placement([base[0] * factor, base[1] * factor, base[2] * factor]);
        if factor != 1.0 {
            for i in 0..3 {
                for j in 0..3 {
                    m[i * 4 + j] *= factor;
                }
            }
        }
        let mut moved = Vec::with_capacity(ids.len());
        for id in &ids {
            moved.push(other.transformed_object_at(*id, &m, format)?);
        }
        let mut t = other.begin("place");
        for o in moved {
            t.replace_object(o)?;
        }
        t.commit();
        Ok(PreparedInsert {
            other,
            doc_units,
            count: ids.len(),
        })
    }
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
        Self {
            doc,
            name: name.to_owned(),
            changes: Vec::new(),
            finished: false,
            modified_before,
        }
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
            return Err(Error::new(
                "the object names a layer the document does not hold",
            ));
        }
        if let Some(g) = object
            .attributes
            .groups
            .iter()
            .find(|g| self.doc.group(**g).is_none())
        {
            return Err(Error::new(format!(
                "the object names group {g:?}, which the document does not hold"
            )));
        }
        let m = object.attributes.material;
        if m != Id::NIL && !self.doc.materials.iter().any(|x| x.id == m) {
            return Err(Error::new(
                "the object names a material the document does not hold",
            ));
        }
        let lt = object.attributes.linetype;
        if lt != Id::NIL && !self.doc.linetypes.iter().any(|x| x.id == lt) {
            return Err(Error::new(
                "the object names a linetype the document does not hold",
            ));
        }
        if let Some(i) = &object.geometry.instance {
            if self.doc.block(i.definition).is_none() {
                return Err(Error::new(
                    "the instance names a block definition the document does not hold",
                ));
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
            self.doc
                .ref_bytes
                .insert(crate::narwhal::hex(&m.sha256), m.bintools.clone());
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
        self.record(Change::Object {
            id,
            before: None,
            after: Some((at, Box::new(object))),
        });
        Ok(id)
    }

    /// Replace an object (same id, same place in document order).
    pub fn replace_object(&mut self, object: Object) -> Result<()> {
        let id = object.id;
        let at = self
            .doc
            .order
            .iter()
            .position(|x| *x == id)
            .ok_or_else(|| Error::new("no such object"))?;
        self.check_object(&object)?;
        self.remember(&object);
        let before = self.doc.objects[&id].clone();
        if before == object {
            return Ok(());
        }
        self.record(Change::Object {
            id,
            before: Some((at, Box::new(before))),
            after: Some((at, Box::new(object))),
        });
        Ok(())
    }

    /// Records object `id` as it is, so that a command which looked at it and found it in
    /// order still is one Undo step (RebuildEdges).
    pub fn rewrite_object(&mut self, id: Id) -> Result<()> {
        let at = self
            .doc
            .order
            .iter()
            .position(|x| *x == id)
            .ok_or_else(|| Error::new("no such object"))?;
        let object = self.doc.objects[&id].clone();
        self.record(Change::Object {
            id,
            before: Some((at, Box::new(object.clone()))),
            after: Some((at, Box::new(object))),
        });
        Ok(())
    }

    pub fn delete_object(&mut self, id: Id) -> Result<()> {
        let at = self
            .doc
            .order
            .iter()
            .position(|x| *x == id)
            .ok_or_else(|| Error::new("no such object"))?;
        let before = self.doc.objects[&id].clone();
        self.record(Change::Object {
            id,
            before: Some((at, Box::new(before))),
            after: None,
        });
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
        self.record(Change::Layer {
            before: None,
            after: Some((at, layer)),
        });
        Ok(id)
    }

    /// Add the layer a full path names ("Parent::Child"), creating every missing parent in
    /// this same record. New layers take `settings`' colour, visibility and lock (OURS).
    /// Refused when the whole path already exists or a name in it is empty.
    pub fn add_layer_path(&mut self, path: &str, settings: &Layer) -> Result<Id> {
        if self.doc.layer_by_path(path).is_some() {
            return Err(Error::new(format!(
                "refused: layer \"{path}\" already exists"
            )));
        }
        let mut parent = Id::NIL;
        let mut prefix = String::new();
        for name in path.split("::") {
            if name.is_empty() {
                return Err(Error::new(format!(
                    "refused: layer path \"{path}\" has an empty name"
                )));
            }
            if !prefix.is_empty() {
                prefix.push_str("::");
            }
            prefix.push_str(name);
            parent = match self.doc.layer_by_path(&prefix) {
                Some(id) => id,
                None => self.add_layer(Layer {
                    id: Id::new_random(),
                    name: name.to_owned(),
                    parent,
                    ..settings.clone()
                })?,
            };
        }
        Ok(parent)
    }

    /// Make a layer of the document current (one Undo record; saved).
    pub fn set_current_layer(&mut self, id: Id) -> Result<()> {
        if self.doc.layer(id).is_none() {
            return Err(Error::new("no such layer"));
        }
        self.change_tables(|t| {
            t.current_layer = id;
            Ok(())
        })
    }

    /// Duplicate a layer: a sibling copy with its settings, layer material and linetype,
    /// and copies of the objects on that layer only; its sublayers are never copied. The
    /// copy takes the next free default name "Layer NN" (01, 02, ...; unused anywhere in
    /// the document) and becomes the current layer. Returns the new layer's id.
    pub fn duplicate_layer(&mut self, id: Id) -> Result<Id> {
        self.duplicate_layer_with(id, true)
    }

    /// [`Self::duplicate_layer`], copying the layer's objects only when `objects` is
    /// true (`false`: the layer with its attributes alone).
    pub fn duplicate_layer_with(&mut self, id: Id, objects: bool) -> Result<Id> {
        let source = self
            .doc
            .layer(id)
            .cloned()
            .ok_or_else(|| Error::new("no such layer"))?;
        let name = (1..)
            .map(|n| format!("Layer {n:02}"))
            .find(|n| !self.doc.layers.iter().any(|l| &l.name == n))
            .expect("a free name");
        let copy = Layer {
            id: Id::new_random(),
            name,
            ..source
        };
        let new = self.add_layer(copy)?;
        self.change_tables(|t| {
            if let Some(m) = t.layer_materials.get(&id).copied() {
                t.layer_materials.insert(new, m);
            }
            if let Some(l) = t.layer_linetypes.get(&id).copied() {
                t.layer_linetypes.insert(new, l);
            }
            Ok(())
        })?;
        for oid in self.doc.order.clone() {
            let o = &self.doc.objects[&oid];
            if objects && o.attributes.layer == id && o.attributes.mode != MODE_BLOCK_MEMBER {
                let mut o = self.doc.duplicate_object(oid)?;
                o.attributes.layer = new;
                self.add_object(o)?;
            }
        }
        self.set_current_layer(new)?;
        Ok(new)
    }

    pub fn set_layer(&mut self, layer: Layer) -> Result<()> {
        let at = self
            .doc
            .layers
            .iter()
            .position(|l| l.id == layer.id)
            .ok_or_else(|| Error::new("no such layer"))?;
        if layer.parent == layer.id
            || (layer.parent != Id::NIL && self.doc.layer(layer.parent).is_none())
        {
            return Err(Error::new("invalid parent layer"));
        }
        // a layer cannot move under its own descendant
        let mut at_parent = layer.parent;
        while at_parent != Id::NIL {
            if at_parent == layer.id {
                return Err(Error::new(
                    "refused: a layer cannot move under its own sublayer",
                ));
            }
            at_parent = self.doc.layer(at_parent).map_or(Id::NIL, |l| l.parent);
        }
        let before = self.doc.layers[at].clone();
        if before == layer {
            return Ok(());
        }
        self.record(Change::Layer {
            before: Some((at, before)),
            after: Some((at, layer)),
        });
        Ok(())
    }

    /// Delete a layer. Refused (by name) while any object is on it, while it has child
    /// layers, when it is the document's current layer or its last layer.
    pub fn delete_layer(&mut self, id: Id) -> Result<()> {
        let at = self
            .doc
            .layers
            .iter()
            .position(|l| l.id == id)
            .ok_or_else(|| Error::new("no such layer"))?;
        let name = &self.doc.layers[at].name;
        if self.doc.layers.len() == 1 {
            return Err(Error::new("refused: a document keeps at least one layer"));
        }
        let held = self
            .doc
            .objects
            .values()
            .filter(|o| o.attributes.layer == id)
            .count();
        if held > 0 {
            return Err(Error::new(format!(
                "refused: layer \"{name}\" still holds {held} object(s)"
            )));
        }
        if self.doc.layers.iter().any(|l| l.parent == id) {
            return Err(Error::new(format!(
                "refused: layer \"{name}\" has child layers"
            )));
        }
        if self.doc.current_layer == id {
            return Err(Error::new(format!(
                "refused: layer \"{name}\" is the current layer"
            )));
        }
        let before = self.doc.layers[at].clone();
        self.record(Change::Layer {
            before: Some((at, before)),
            after: None,
        });
        Ok(())
    }

    /// Move a layer under `parent` (Id::NIL: top level).
    pub fn move_layer(&mut self, id: Id, parent: Id) -> Result<()> {
        let layer = Layer {
            parent,
            ..self
                .doc
                .layer(id)
                .ok_or_else(|| Error::new("no such layer"))?
                .clone()
        };
        self.set_layer(layer)
    }

    /// Delete a layer and all its sublayers. OURS (our documented rule): `delete_layer`
    /// refuses a parent with children; this deletes the whole tree in one record, refused
    /// by name when any layer in it holds objects or is the current layer.
    pub fn delete_layer_tree(&mut self, id: Id) -> Result<()> {
        self.doc
            .layer(id)
            .ok_or_else(|| Error::new("no such layer"))?;
        let mut order = Vec::new(); // children before parents
        fn walk(doc: &Document, id: Id, out: &mut Vec<Id>) {
            for l in doc.layers.iter().filter(|l| l.parent == id) {
                walk(doc, l.id, out);
            }
            out.push(id);
        }
        walk(self.doc, id, &mut order);
        for l in &order {
            let held = self
                .doc
                .objects
                .values()
                .filter(|o| o.attributes.layer == *l)
                .count();
            let name = self.doc.layer_full_path(*l).unwrap_or_default();
            if held > 0 {
                return Err(Error::new(format!(
                    "refused: layer \"{name}\" still holds {held} object(s)"
                )));
            }
            if self.doc.current_layer == *l {
                return Err(Error::new(format!(
                    "refused: layer \"{name}\" is the current layer"
                )));
            }
        }
        for l in order {
            self.delete_layer(l)?;
        }
        Ok(())
    }

    /// Add a group (membership is set on objects' attributes).
    pub fn add_group(&mut self, name: &str) -> Result<Id> {
        let id = Id::new_random();
        let at = self.doc.groups.len();
        self.record(Change::Group {
            before: None,
            after: Some((
                at,
                Group {
                    id,
                    name: name.to_owned(),
                },
            )),
        });
        Ok(id)
    }

    pub fn rename_group(&mut self, id: Id, name: &str) -> Result<()> {
        let at = self
            .doc
            .groups
            .iter()
            .position(|g| g.id == id)
            .ok_or_else(|| Error::new("no such group"))?;
        let before = self.doc.groups[at].clone();
        if before.name == name {
            return Ok(());
        }
        let after = Group {
            id,
            name: name.to_owned(),
        };
        self.record(Change::Group {
            before: Some((at, before)),
            after: Some((at, after)),
        });
        Ok(())
    }

    /// Delete a group. Refused while any object (block members included) is in it:
    /// ungroup first, in the same transaction.
    pub fn delete_group(&mut self, id: Id) -> Result<()> {
        let at = self
            .doc
            .groups
            .iter()
            .position(|g| g.id == id)
            .ok_or_else(|| Error::new("no such group"))?;
        let held = self
            .doc
            .objects
            .values()
            .filter(|o| o.attributes.groups.contains(&id))
            .count();
        if held > 0 {
            return Err(Error::new(format!(
                "refused: group \"{}\" still holds {held} object(s)",
                self.doc.groups[at].name
            )));
        }
        let before = self.doc.groups[at].clone();
        self.record(Change::Group {
            before: Some((at, before)),
            after: None,
        });
        Ok(())
    }

    /// Explode a block instance one level (as the reference application's Explode): each definition member,
    /// moved by the instance placement, becomes a new object on its own layer with the
    /// member's attributes (mode normal, a colour/material "by parent" taking the
    /// instance's). The instance is deleted. Returns the new objects' ids.
    pub fn explode(&mut self, id: Id) -> Result<Vec<Id>> {
        let instance = self
            .doc
            .object(id)
            .ok_or_else(|| Error::new("no such object"))?
            .clone();
        let placement = instance
            .geometry
            .instance
            .clone()
            .ok_or_else(|| Error::new("not a block instance"))?;
        let block = self
            .doc
            .block(placement.definition)
            .ok_or_else(|| Error::new("the block definition is missing"))?
            .clone();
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

    pub(crate) fn change_tables(
        &mut self,
        edit: impl FnOnce(&mut Tables) -> Result<()>,
    ) -> Result<()> {
        let before = self.doc.tables();
        let mut after = before.clone();
        edit(&mut after)?;
        if after != before {
            self.record(Change::Tables {
                before: Box::new(before),
                after: Box::new(after),
            });
        }
        Ok(())
    }

    fn scale_all_objects(&mut self, factor: f64) -> Result<()> {
        let s = [
            factor, 0.0, 0.0, 0.0, 0.0, factor, 0.0, 0.0, 0.0, 0.0, factor, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        for id in self.doc.order.clone() {
            let source = self
                .doc
                .objects
                .get(&id)
                .cloned()
                .ok_or_else(|| Error::new("no such object"))?;
            // What is on a page has the page's unit; a detail goes on showing the same.
            if self.doc.page_of(&source).is_some() {
                if let Some(d) = self.doc.detail_scaled(source, factor)? {
                    self.replace_object(d)?;
                }
                continue;
            }
            let scaled = match &source.geometry.instance {
                // S X S^-1: the placement's translation scales, its linear part does not
                // (the definition's members are scaled themselves)
                Some(i) => {
                    if i.xform[12..16] != [0.0, 0.0, 0.0, 1.0] {
                        return Err(Error::new(
                            "refused: a block instance has a projective placement",
                        ));
                    }
                    let mut x = i.xform;
                    for k in [3, 7, 11] {
                        x[k] *= factor;
                    }
                    let mut bytes: std::sync::Arc<[u8]> =
                        crate::ffi::build_instance(&i.definition.0, &x)?.into();
                    for (k, v) in &source.geometry.user_strings {
                        bytes = crate::ffi::set_user_string(&bytes, k, Some(v))?.into();
                    }
                    Object {
                        geometry: crate::geometry_from(bytes)?,
                        ..source
                    }
                }
                None => self.doc.transformed_object(id, &s)?,
            };
            self.replace_object(scaled)?;
            self.object_moved(id, &s)?;
        }
        Ok(())
    }

    /// Change the unit system. With `scale` (the prompt's Yes) every object is scaled about
    /// the world origin by the conversion factor; without it the numbers are kept. The
    /// tolerance is not converted. Returns the factor applied (1 when not scaling).
    /// OURS: named construction planes and views are not scaled.
    pub fn set_units(&mut self, units: u32, scale: bool) -> Result<f64> {
        self.set_unit_system(units, scale, None, None)
    }

    /// Change the unit system, custom units (11) included -- model.py `set_unit_system`.
    /// `meters_per_custom` is required for, and only accepted with, custom units; the scale
    /// and `custom_name` are stored as the reserved document texts
    /// [`crate::CUSTOM_UNIT_SCALE_KEY`] / [`crate::CUSTOM_UNIT_NAME_KEY`] (so they undo with
    /// the unit) and `save_3dm` writes them into the file's own unit fields. Without a
    /// `custom_name` a document that stays in custom units keeps its name. With `scale`, a
    /// changed unit (or custom scale) scales every object about the world origin by the
    /// physical conversion factor, which is returned (1 otherwise).
    pub fn set_unit_system(
        &mut self,
        units: u32,
        scale: bool,
        meters_per_custom: Option<f64>,
        custom_name: Option<&str>,
    ) -> Result<f64> {
        use narwhal_pure_core::units_layer_states as ul;
        const MM: u32 = 2;
        let custom = units == crate::CUSTOM_UNITS;
        let (validated, new_mm) = if custom {
            let m = meters_per_custom.ok_or_else(|| {
                Error::new("CustomUnits requires a positive finite meters_per_custom scale")
            })?;
            (Some(m), crate::custom_unit_mm(m)?)
        } else {
            if meters_per_custom.is_some() {
                return Err(Error::new(format!(
                    "{} has a fixed scale and does not accept meters_per_custom",
                    crate::io::unit_name(units)
                )));
            }
            (None, Document::unit_scale(units, MM)?)
        };
        let old = self.doc.units;
        let stored = self.doc.reserved_text(crate::CUSTOM_UNIT_NAME_KEY);
        let new_name = ul::plan_custom_unit_name(
            custom,
            old == crate::CUSTOM_UNITS,
            custom_name,
            stored.as_deref(),
        )
        .map_err(crate::custom_unit_name_error)?
        .map(str::to_owned);
        let old_custom = self.doc.custom_unit_scale();
        let changed =
            units != old || (custom && old_custom.as_ref().map_or(true, |c| *c != validated));
        let mut factor = 1.0;
        if scale && changed {
            let old_mm = if old == crate::CUSTOM_UNITS {
                match old_custom {
                    Err(e) => {
                        return Err(Error::new(format!(
                            "{} -- change units without scaling to overwrite it",
                            e.message()
                        )))
                    }
                    Ok(Some(m)) => crate::custom_unit_mm(m)?,
                    Ok(None) => return Err(Self::no_fixed_size(old, units)),
                }
            } else {
                Document::unit_scale(old, MM).map_err(|_| Self::no_fixed_size(old, units))?
            };
            factor = ul::custom_unit_conversion_factor(old_mm, new_mm)
                .ok_or_else(|| Error::new("refused: no length conversion between these units"))?;
        }
        let scale_text = validated.map(|m| format!("{m:?}"));
        self.apply_document_settings(
            Some((units, factor, scale_text, new_name)),
            None,
            None,
            None,
        )
    }

    fn no_fixed_size(old: u32, new: u32) -> Error {
        Error::new(format!(
            "the current unit system ({}) has no fixed size, so the model cannot be scaled \
             to {} -- change it without scaling",
            crate::io::unit_name(old),
            crate::io::unit_name(new)
        ))
    }

    /// The absolute tolerance (in model units).
    pub fn set_tolerance(&mut self, tolerance: f64) -> Result<()> {
        self.set_document_settings(None, false, Some(tolerance), None, None)?;
        Ok(())
    }

    /// The angle tolerance (in degrees).
    pub fn set_angle_tolerance_degrees(&mut self, degrees: f64) -> Result<()> {
        self.set_document_settings(None, false, None, Some(degrees), None)?;
        Ok(())
    }

    /// The relative tolerance ratio.
    pub fn set_relative_tolerance(&mut self, relative: f64) -> Result<()> {
        self.set_document_settings(None, false, None, None, Some(relative))?;
        Ok(())
    }

    /// Update unit system (with optional geometry scaling about the world origin) and/or
    /// model tolerances atomically within this transaction (one Undo record on commit).
    /// Any validation or mid-operation failure rolls back every change made by this call.
    /// Returns the scaling factor applied (`1.0` when not scaling).
    pub fn set_document_settings(
        &mut self,
        units: Option<u32>,
        scale: bool,
        absolute_tolerance: Option<f64>,
        angle_tolerance_degrees: Option<f64>,
        relative_tolerance: Option<f64>,
    ) -> Result<f64> {
        let factor = match units {
            Some(u) => {
                Document::unit_scale(u, u)?;
                if scale {
                    Document::unit_scale(self.doc.units, u)?
                } else {
                    1.0
                }
            }
            None => 1.0,
        };
        self.apply_document_settings(
            units.map(|u| (u, factor, None, None)),
            absolute_tolerance,
            angle_tolerance_degrees,
            relative_tolerance,
        )
    }

    /// `units`: (unit code, scale factor, custom scale text, custom name); a unit change
    /// always rewrites (or clears) both custom-unit texts.
    fn apply_document_settings(
        &mut self,
        units: Option<(u32, f64, Option<String>, Option<String>)>,
        absolute_tolerance: Option<f64>,
        angle_tolerance_degrees: Option<f64>,
        relative_tolerance: Option<f64>,
    ) -> Result<f64> {
        let factor = units.as_ref().map_or(1.0, |u| u.1);
        if absolute_tolerance.is_some_and(|tol| !(tol > 0.0 && tol.is_finite())) {
            return Err(Error::new(
                "refused: the tolerance must be a positive number",
            ));
        }
        if angle_tolerance_degrees.is_some_and(|ang| !(ang > 0.0 && ang.is_finite())) {
            return Err(Error::new(
                "refused: the angle tolerance must be a positive number",
            ));
        }
        if relative_tolerance.is_some_and(|rel| !(rel > 0.0 && rel.is_finite())) {
            return Err(Error::new(
                "refused: the relative tolerance must be a positive number",
            ));
        }

        let start = self.changes.len();
        let modified_before = self.doc.modified;
        let result = (|| {
            if factor != 1.0 {
                self.scale_all_objects(factor)?;
            }
            self.change_tables(|t| {
                if let Some((u, _, scale_text, name)) = &units {
                    t.units = *u;
                    set_text(
                        &mut t.document_text,
                        crate::CUSTOM_UNIT_SCALE_KEY,
                        scale_text.as_deref(),
                    );
                    set_text(
                        &mut t.document_text,
                        crate::CUSTOM_UNIT_NAME_KEY,
                        name.as_deref(),
                    );
                }
                if let Some(tol) = absolute_tolerance {
                    t.tolerance = tol;
                }
                if let Some(ang) = angle_tolerance_degrees {
                    t.angle_tolerance_radians = ang.to_radians();
                }
                if let Some(rel) = relative_tolerance {
                    t.relative_tolerance = rel;
                }
                Ok(())
            })?;
            Ok(factor)
        })();
        if result.is_err() {
            for change in self.changes.drain(start..).rev() {
                apply(self.doc, &change, false);
            }
            self.doc.modified = modified_before;
        }
        result
    }

    /// Set (Some) or remove (None) a document user text entry; a new key goes last.
    pub fn set_document_user_text(&mut self, key: &str, value: Option<&str>) -> Result<()> {
        if key.is_empty() {
            return Err(Error::new("refused: a user text key cannot be empty"));
        }
        let reserved = key.get(..crate::RESERVED_TEXT_PREFIX.len());
        if reserved.is_some_and(|p| crate::same_text_key(p, crate::RESERVED_TEXT_PREFIX)) {
            return Err(Error::new(format!(
                "refused: user text keys starting \"{}\" are reserved",
                crate::RESERVED_TEXT_PREFIX
            )));
        }
        self.set_reserved_text(key, value)
    }

    /// Set the model base point (ModelBasePoint): stored exactly; the origin removes it.
    pub fn set_model_base_point(&mut self, p: [f64; 3]) -> Result<()> {
        if p.iter().any(|x| !x.is_finite()) {
            return Err(Error::new("refused: the base point must be finite"));
        }
        if p == [0.0; 3] {
            return self.set_reserved_text(crate::MODEL_BASE_POINT_KEY, None);
        }
        let text = format!("{},{},{}", p[0], p[1], p[2]);
        self.set_reserved_text(crate::MODEL_BASE_POINT_KEY, Some(&text))
    }

    /// Set the document hatch scaling (HatchScale); the default (enabled at 1) removes it.
    pub fn set_hatch_scaling(&mut self, enabled: bool, scale: f64) -> Result<()> {
        if !(scale.is_finite() && scale > 0.0) {
            return Err(Error::new("refused: the hatch scale must be above zero"));
        }
        if enabled && scale == 1.0 {
            return self.set_reserved_text(crate::HATCH_SCALING_KEY, None);
        }
        let on = if enabled { "Enabled" } else { "Disabled" };
        let text = format!("{on},{scale}");
        self.set_reserved_text(crate::HATCH_SCALING_KEY, Some(&text))
    }

    pub(crate) fn set_reserved_text(&mut self, key: &str, value: Option<&str>) -> Result<()> {
        self.change_tables(|t| {
            set_text(&mut t.document_text, key, value);
            Ok(())
        })
    }

    /// Set (Some) or remove (None) an object's attribute user text.
    pub fn set_object_user_text(&mut self, id: Id, key: &str, value: Option<&str>) -> Result<()> {
        if key.is_empty() {
            return Err(Error::new("refused: a user text key cannot be empty"));
        }
        let mut o = self
            .doc
            .object(id)
            .ok_or_else(|| Error::new("no such object"))?
            .clone();
        set_text(&mut o.attributes.user_strings, key, value);
        self.replace_object(o)
    }

    /// Set (Some) or remove (None) user text on an object's GEOMETRY. It is written into the
    /// stored geometry itself, which is what both file formats save; the exact master, the
    /// recipe and every other entry stay as they are. openNURBS finds a key without case and
    /// keeps the old spelling, so an entry spelled another way is removed first.
    pub fn set_geometry_user_text(&mut self, id: Id, key: &str, value: Option<&str>) -> Result<()> {
        if key.is_empty() {
            return Err(Error::new("refused: a user text key cannot be empty"));
        }
        let mut o = self
            .doc
            .object(id)
            .ok_or_else(|| Error::new("no such object"))?
            .clone();
        let respelled = o
            .geometry
            .user_strings
            .iter()
            .any(|(k, _)| k != key && crate::same_text_key(k, key));
        if respelled {
            o = self.doc.object_with_geometry_user_string(&o, key, None)?;
        }
        if value.is_some() || !respelled {
            o = self.doc.object_with_geometry_user_string(&o, key, value)?;
        }
        self.replace_object(o)
    }

    fn edit_attributes(&mut self, id: Id, edit: impl FnOnce(&mut crate::Attributes)) -> Result<()> {
        let mut o = self
            .doc
            .object(id)
            .ok_or_else(|| Error::new("no such object"))?
            .clone();
        edit(&mut o.attributes);
        self.replace_object(o)
    }

    /// Properties: the object's name.
    pub fn set_object_name(&mut self, id: Id, name: &str) -> Result<()> {
        self.edit_attributes(id, |a| a.name = name.to_owned())
    }

    /// Properties: move the object to a layer of the document (an unknown layer is refused
    /// by `replace_object`).
    pub fn set_object_layer(&mut self, id: Id, layer: Id) -> Result<()> {
        self.edit_attributes(id, |a| a.layer = layer)
    }

    /// Properties: display colour and its source (0 layer, 1 object, 2 material, 3 parent).
    pub fn set_object_color(&mut self, id: Id, source: u8, color: crate::Color) -> Result<()> {
        if source > 3 {
            return Err(Error::new("refused: unknown colour source"));
        }
        self.edit_attributes(id, |a| {
            a.color_source = source;
            a.color = color;
        })
    }

    /// Properties: linetype and its source (0 layer, 1 object, 3 parent); `linetype` is one
    /// of the document's linetypes, or Id::NIL for continuous.
    pub fn set_object_linetype(&mut self, id: Id, source: u8, linetype: Id) -> Result<()> {
        if !matches!(source, 0 | 1 | 3) {
            return Err(Error::new("refused: unknown linetype source"));
        }
        if linetype != Id::NIL && !self.doc.linetypes.iter().any(|l| l.id == linetype) {
            return Err(Error::new("no such linetype"));
        }
        self.edit_attributes(id, |a| {
            a.linetype_source = source;
            a.linetype = linetype;
        })
    }

    /// Properties: render material and its source (0 layer, 1 object, 3 parent); `material`
    /// is one of the document's materials, or Id::NIL for none.
    pub fn set_object_material(&mut self, id: Id, source: u8, material: Id) -> Result<()> {
        if !matches!(source, 0 | 1 | 3) {
            return Err(Error::new("refused: unknown material source"));
        }
        if material != Id::NIL && !self.doc.materials.iter().any(|m| m.id == material) {
            return Err(Error::new("no such material"));
        }
        self.edit_attributes(id, |a| {
            a.material_source = source;
            a.material = material;
        })
    }

    /// Properties: print colour and its source (0 layer, 1 object, 2 display colour, 3 parent).
    pub fn set_object_print_color(
        &mut self,
        id: Id,
        source: u8,
        color: crate::Color,
    ) -> Result<()> {
        if source > 3 {
            return Err(Error::new("refused: unknown print colour source"));
        }
        self.edit_attributes(id, |a| {
            a.print_color_source = source;
            a.print_color = color;
        })
    }

    /// Properties: print width in millimetres (0 default, below 0 not printed) and its
    /// source (0 layer, 1 object, 3 parent).
    pub fn set_object_print_width(&mut self, id: Id, source: u8, width: f64) -> Result<()> {
        if !matches!(source, 0 | 1 | 3) {
            return Err(Error::new("refused: unknown print width source"));
        }
        if !width.is_finite() {
            return Err(Error::new("refused: the print width must be a number"));
        }
        self.edit_attributes(id, |a| {
            a.print_width_source = source;
            a.print_width = width;
        })
    }

    /// ON_3dmObjectAttributes::LinetypePatternScale: a positive finite factor (1 default).
    pub fn set_object_linetype_scale(&mut self, id: Id, scale: f64) -> Result<()> {
        if !(scale.is_finite() && scale > 0.0) {
            return Err(Error::new(
                "refused: the linetype scale must be a positive number",
            ));
        }
        self.edit_attributes(id, |a| a.linetype_scale = scale)
    }

    /// ON_3dmObjectAttributes::m_display_order (0: the default, creation order).
    pub fn set_object_draw_order(&mut self, id: Id, order: i32) -> Result<()> {
        self.edit_attributes(id, |a| a.draw_order = order)
    }

    /// ON_3dmObjectAttributes::m_dmref: the object's own display modes, whole
    /// ([`crate::Attributes::display_modes`]). Two entries for one viewport are refused.
    pub fn set_object_display_modes(&mut self, id: Id, modes: Vec<(Id, Id)>) -> Result<()> {
        let twice = |k: usize| modes[..k].iter().any(|m| m.0 == modes[k].0);
        if (0..modes.len()).any(twice) {
            return Err(Error::new("refused: two display modes for one viewport"));
        }
        self.edit_attributes(id, |a| a.display_modes = modes)
    }

    /// ON_3dmObjectAttributes::ClippingPlaneLabelStyle (0 none, 1 dot, 2 text).
    pub fn set_object_clip_label(&mut self, id: Id, style: u8) -> Result<()> {
        if style > 2 {
            return Err(Error::new("refused: unknown clipping plane label style"));
        }
        self.edit_attributes(id, |a| a.clip_label = style)
    }

    /// ON_3dmObjectAttributes::SectionAttributesSource (0 layer, 1 object, 2 parent, 3 the
    /// cutting clipping plane) and CustomSectionStyle (None removes it). A fill mode other
    /// than 0 none, 1 viewport or 2 solid colour is refused.
    pub fn set_object_section_style(
        &mut self,
        id: Id,
        source: u8,
        style: Option<crate::SectionStyle>,
    ) -> Result<()> {
        if source > 3 {
            return Err(Error::new("refused: unknown section attributes source"));
        }
        if style
            .as_ref()
            .is_some_and(|s| s.fill > 2 || !s.boundary_width_scale.is_finite())
        {
            return Err(Error::new("refused: unknown section fill mode"));
        }
        self.edit_attributes(id, |a| {
            a.section_source = source;
            a.section_style = style;
        })
    }

    /// Replace the named construction planes (names unique and non-empty; axes that make a
    /// plane).
    pub fn set_named_cplanes(&mut self, planes: Vec<NamedCPlane>) -> Result<()> {
        unique_names(planes.iter().map(|p| p.name.as_str()), "construction plane")?;
        for p in &planes {
            let (x, y) = (p.x_axis, p.y_axis);
            let c = [
                x[1] * y[2] - x[2] * y[1],
                x[2] * y[0] - x[0] * y[2],
                x[0] * y[1] - x[1] * y[0],
            ];
            if c.iter().map(|v| v * v).sum::<f64>() < 1e-24
                || p.origin.iter().any(|v| !v.is_finite())
            {
                return Err(Error::new(format!(
                    "refused: construction plane \"{}\" has no plane",
                    p.name
                )));
            }
        }
        self.change_tables(|t| {
            t.cplanes = planes;
            Ok(())
        })
    }

    /// Replace the named views (names and ids unique; a valid frustum).
    pub fn set_named_views(&mut self, views: Vec<NamedView>) -> Result<()> {
        unique_names(views.iter().map(|v| v.name.as_str()), "view")?;
        let mut ids = std::collections::HashSet::new();
        for v in &views {
            let [l, r, b, t, n, f] = v.frustum;
            if !ids.insert(v.id) || v.id == Id::NIL {
                return Err(Error::new(format!(
                    "refused: view \"{}\" needs its own id",
                    v.name
                )));
            }
            if !(l < r && b < t && n > 0.0 && n < f) {
                return Err(Error::new(format!(
                    "refused: view \"{}\" has no valid frustum",
                    v.name
                )));
            }
        }
        if let Some(v) = views
            .iter()
            .find(|v| v.source.is_some_and(|i| i >= self.doc.base.views.len()))
        {
            return Err(Error::new(format!(
                "view \"{}\" names a source view the file does not hold",
                v.name
            )));
        }
        self.change_tables(|t| {
            t.views = views;
            Ok(())
        })
    }

    /// A new render material; assign it with `Attributes::material` and
    /// `set_material_source(SOURCE_OBJECT)`.
    pub fn add_material(&mut self, name: &str, diffuse: Color) -> Result<Id> {
        unique_names(
            self.doc
                .materials
                .iter()
                .map(|m| m.name.as_str())
                .chain([name]),
            "material",
        )?;
        let id = Id::new_random();
        self.change_tables(|t| {
            t.materials.push(Material {
                id,
                name: name.to_owned(),
                diffuse,
                transparency: 0.0,
                texture: String::new(),
            });
            Ok(())
        })?;
        Ok(id)
    }

    /// Rename a material or change its basic (diffuse) colour.
    pub fn edit_material(&mut self, id: Id, name: &str, diffuse: Color) -> Result<()> {
        unique_names(
            self.doc
                .materials
                .iter()
                .filter(|m| m.id != id)
                .map(|m| m.name.as_str())
                .chain([name]),
            "material",
        )?;
        self.change_tables(|t| {
            let m = t
                .materials
                .iter_mut()
                .find(|m| m.id == id)
                .ok_or_else(|| Error::new("no such material"))?;
            m.name = name.to_owned();
            m.diffuse = diffuse;
            Ok(())
        })
    }

    /// Set a material's transparency (0 opaque .. 1 fully clear); outside 0..1 refused.
    pub fn set_material_transparency(&mut self, id: Id, transparency: f64) -> Result<()> {
        if !(0.0..=1.0).contains(&transparency) {
            return Err(Error::new(
                "refused: transparency is 0 (opaque) to 1 (clear)",
            ));
        }
        self.change_tables(|t| {
            t.materials
                .iter_mut()
                .find(|m| m.id == id)
                .ok_or_else(|| Error::new("no such material"))?
                .transparency = transparency;
            Ok(())
        })
    }

    /// The Picture command: an exact planar rectangle `corner` + s*`x` + t*`y` (s, t in
    /// 0..1; one bilinear NURBS face, the plane exactly) on `layer`, with a new
    /// "Picture" material whose bitmap texture is `image_name`, and the image itself
    /// embedded in the document under that name (MEASURED help: "A Picture material
    /// will be created"). An embedded name already holding other bytes is refused.
    pub fn add_picture(
        &mut self,
        corner: [f64; 3],
        x: [f64; 3],
        y: [f64; 3],
        image_name: &str,
        image: &[u8],
        layer: Id,
    ) -> Result<Id> {
        if image_name.is_empty() || image.is_empty() {
            return Err(Error::new(
                "refused: a picture needs a named, non-empty image",
            ));
        }
        let cross = [
            x[1] * y[2] - x[2] * y[1],
            x[2] * y[0] - x[0] * y[2],
            x[0] * y[1] - x[1] * y[0],
        ];
        let area = cross.iter().map(|v| v * v).sum::<f64>();
        if area.is_nan() || area <= 0.0 || corner.iter().chain(&x).chain(&y).any(|v| !v.is_finite())
        {
            return Err(Error::new(
                "refused: a picture needs a non-degenerate rectangle",
            ));
        }
        match self.doc.embedded.iter().find(|e| e.name == image_name) {
            Some(e) if &*e.bytes != image => {
                return Err(Error::new(
                    "refused: another image is already embedded under that name",
                ))
            }
            _ => {}
        }
        let p = |s: f64, t: f64| [0, 1, 2].map(|k| corner[k] + s * x[k] + t * y[k]);
        let cv: Vec<f64> = [p(0.0, 0.0), p(0.0, 1.0), p(1.0, 0.0), p(1.0, 1.0)]
            .iter()
            .flatten()
            .copied()
            .collect();
        let surface =
            crate::build::nurbs_surface(false, [2, 2], [2, 2], &cv, &[0.0, 1.0], &[0.0, 1.0])?;
        let geometry = crate::build::brep_from_surface(&surface)?;
        let mut n = 1;
        let name = loop {
            let name = if n == 1 {
                "Picture".to_string()
            } else {
                format!("Picture {n}")
            };
            if !self.doc.materials.iter().any(|m| m.name == name) {
                break name;
            }
            n += 1;
        };
        let material = Id::new_random();
        let (image_name, image): (String, std::sync::Arc<[u8]>) = (image_name.into(), image.into());
        self.change_tables(|t| {
            t.materials.push(Material {
                id: material,
                name,
                diffuse: [255, 255, 255, 255],
                transparency: 0.0,
                texture: image_name.clone(),
            });
            if !t.embedded.iter().any(|e| e.name == image_name) {
                t.embedded.push(crate::EmbeddedFile {
                    name: image_name,
                    bytes: image,
                });
            }
            Ok(())
        })?;
        let object = self.doc.new_object(geometry, layer)?;
        let id = self.add_object(object)?;
        self.set_object_material(id, 1, material)?;
        Ok(id)
    }

    /// Assign a layer's render material (None: the default material).
    pub fn set_layer_material(&mut self, layer: Id, material: Option<Id>) -> Result<()> {
        if self.doc.layer(layer).is_none() {
            return Err(Error::new("no such layer"));
        }
        let id = material.unwrap_or(Id::NIL);
        if id != Id::NIL && !self.doc.materials.iter().any(|m| m.id == id) {
            return Err(Error::new("no such material"));
        }
        self.change_tables(|t| {
            t.layer_materials.insert(layer, id);
            Ok(())
        })
    }

    /// Delete a material. OURS (our rule, documented): while any object or layer names it,
    /// the delete is refused unless `replacement` is given; then every object and layer
    /// naming it is reassigned to the replacement in this same transaction (sources
    /// unchanged), so nothing is left pointing at a missing material.
    pub fn delete_material(&mut self, id: Id, replacement: Option<Id>) -> Result<()> {
        let name = self
            .doc
            .materials
            .iter()
            .find(|m| m.id == id)
            .ok_or_else(|| Error::new("no such material"))?
            .name
            .clone();
        if let Some(r) = replacement {
            if r == id || !self.doc.materials.iter().any(|m| m.id == r) {
                return Err(Error::new(
                    "refused: the replacement must be another material of the document",
                ));
            }
        }
        let users: Vec<Id> = self
            .doc
            .order
            .iter()
            .copied()
            .filter(|o| self.doc.objects[o].attributes.material == id)
            .collect();
        let layers: Vec<Id> = self
            .doc
            .layer_materials
            .iter()
            .filter(|(_, m)| **m == id)
            .map(|(l, _)| *l)
            .collect();
        let Some(to) = replacement else {
            if users.is_empty() && layers.is_empty() {
                return self.change_tables(|t| {
                    t.materials.retain(|m| m.id != id);
                    Ok(())
                });
            }
            return Err(Error::new(format!(
                "refused: material \"{name}\" is used by {} object(s) and {} layer(s); name a replacement",
                users.len(), layers.len())));
        };
        for o in users {
            let mut object = self.doc.objects[&o].clone();
            object.attributes.material = to;
            self.replace_object(object)?;
        }
        self.change_tables(|t| {
            for l in layers {
                t.layer_materials.insert(l, to);
            }
            t.materials.retain(|m| m.id != id);
            Ok(())
        })
    }

    /// A new linetype. OURS: the pattern alternates line and space segments, starting with
    /// a line, every length positive (mm on printed output); names are unique.
    pub fn add_linetype(&mut self, name: &str, segments: Vec<(f64, bool)>) -> Result<Id> {
        unique_names(
            self.doc
                .linetypes
                .iter()
                .map(|l| l.name.as_str())
                .chain([name]),
            "linetype",
        )?;
        if segments.is_empty()
            || !segments.len().is_multiple_of(2)
            || segments
                .iter()
                .enumerate()
                .any(|(i, (len, line))| *line != (i % 2 == 0) || !(*len > 0.0 && len.is_finite()))
        {
            return Err(Error::new(
                "refused: a linetype pattern alternates line and space segments of positive length",
            ));
        }
        let id = Id::new_random();
        self.change_tables(|t| {
            t.linetypes.push(Linetype {
                id,
                name: name.to_owned(),
                segments,
                model_distances: false,
            });
            Ok(())
        })?;
        Ok(id)
    }

    pub fn rename_linetype(&mut self, id: Id, name: &str) -> Result<()> {
        unique_names(
            self.doc
                .linetypes
                .iter()
                .filter(|l| l.id != id)
                .map(|l| l.name.as_str())
                .chain([name]),
            "linetype",
        )?;
        self.change_tables(|t| {
            t.linetypes
                .iter_mut()
                .find(|l| l.id == id)
                .ok_or_else(|| Error::new("no such linetype"))?
                .name = name.to_owned();
            Ok(())
        })
    }

    /// Assign a layer's linetype (None: continuous).
    pub fn set_layer_linetype(&mut self, layer: Id, linetype: Option<Id>) -> Result<()> {
        if self.doc.layer(layer).is_none() {
            return Err(Error::new("no such layer"));
        }
        let id = linetype.unwrap_or(Id::NIL);
        if id != Id::NIL && !self.doc.linetypes.iter().any(|l| l.id == id) {
            return Err(Error::new("no such linetype"));
        }
        self.change_tables(|t| {
            t.layer_linetypes.insert(layer, id);
            Ok(())
        })
    }

    /// Make a dimension style of the document current.
    pub fn set_current_dim_style(&mut self, id: Id) -> Result<()> {
        if !self.doc.dim_styles.iter().any(|d| d.id == id) {
            return Err(Error::new("no such dimension style"));
        }
        self.change_tables(|t| {
            t.current_dim_style = id;
            Ok(())
        })
    }

    /// Set a dimension style's text height and arrow size (both positive).
    pub fn edit_dim_style(&mut self, id: Id, text_height: f64, arrow_size: f64) -> Result<()> {
        if !(text_height > 0.0
            && text_height.is_finite()
            && arrow_size > 0.0
            && arrow_size.is_finite())
        {
            return Err(Error::new(
                "refused: text height and arrow size must be positive",
            ));
        }
        self.change_tables(|t| {
            let d: &mut DimStyle = t
                .dim_styles
                .iter_mut()
                .find(|d| d.id == id)
                .ok_or_else(|| Error::new("no such dimension style"))?;
            d.text_height = text_height;
            d.arrow_size = arrow_size;
            Ok(())
        })
    }

    /// the reference application's Block: a new definition named `name` from `members`, moved so `base` is
    /// its origin; the members become definition members and one instance placed at `base`
    /// (on the current layer, else the first member's) takes their place. Returns the
    /// definition's and the instance's ids.
    pub fn create_block(&mut self, name: &str, base: [f64; 3], members: &[Id]) -> Result<(Id, Id)> {
        unique_names(
            self.doc
                .blocks
                .iter()
                .map(|b| b.name.as_str())
                .chain([name]),
            "block definition",
        )?;
        if members.is_empty() {
            return Err(Error::new(
                "refused: a block definition needs at least one object",
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for m in members {
            let o = self
                .doc
                .object(*m)
                .ok_or_else(|| Error::new("no such object"))?;
            if o.attributes.mode == MODE_BLOCK_MEMBER || !seen.insert(*m) {
                return Err(Error::new(
                    "refused: an object is already a block definition member (or listed twice)",
                ));
            }
        }
        let to_origin = translation([-base[0], -base[1], -base[2]]);
        for m in members {
            let mut o = self.doc.transformed_object(*m, &to_origin)?;
            o.attributes.mode = MODE_BLOCK_MEMBER;
            o.attributes.visible = true;
            self.replace_object(o)?;
        }
        let id = Id::new_random();
        let block = crate::BlockDefinition {
            id,
            name: name.to_owned(),
            members: members.to_vec(),
        };
        self.change_tables(|t| {
            t.blocks.push(block);
            Ok(())
        })?;
        let layer = if self.doc.layer(self.doc.current_layer).is_some() {
            self.doc.current_layer
        } else {
            self.doc.objects[&members[0]].attributes.layer
        };
        let instance = self.insert(id, &translation(base), layer)?;
        Ok((id, instance))
    }

    /// the reference application's Insert: a new instance of a block definition placed by row-major `xform`.
    pub fn insert(&mut self, definition: Id, xform: &[f64; 16], layer: Id) -> Result<Id> {
        let object = self.doc.new_instance(definition, xform, layer)?;
        self.add_object(object)
    }

    /// Points block instance `id` at `definition` placed by row-major `xform`, keeping its
    /// object id, place in document order and attributes (ReplaceBlock, CreateUniqueBlock,
    /// BlockResetScale). No change records nothing.
    pub fn set_instance(&mut self, id: Id, definition: Id, xform: &[f64; 16]) -> Result<()> {
        let old = self
            .doc
            .object(id)
            .ok_or_else(|| Error::new("no such object"))?;
        if old.geometry.instance.is_none() {
            return Err(Error::new("refused: the object is not a block instance"));
        }
        let attributes = old.attributes.clone();
        let mut object = self.doc.new_instance(definition, xform, attributes.layer)?;
        object.id = id;
        object.attributes = attributes;
        self.replace_object(object)
    }

    /// A copy of block definition `definition` named `name`: every member object copied
    /// exactly (geometry, exact master, attributes) under a new id. Returns the new
    /// definition's id (CreateUniqueBlock).
    pub fn duplicate_block(&mut self, definition: Id, name: &str) -> Result<Id> {
        let source = self
            .doc
            .block(definition)
            .ok_or_else(|| Error::new("no such block definition"))?
            .clone();
        unique_names(
            self.doc
                .blocks
                .iter()
                .map(|b| b.name.as_str())
                .chain([name]),
            "block definition",
        )?;
        let mut members = Vec::with_capacity(source.members.len());
        for m in &source.members {
            let o = self.doc.duplicate_object(*m)?;
            members.push(self.add_object(o)?);
        }
        let id = Id::new_random();
        let block = crate::BlockDefinition {
            id,
            name: name.to_owned(),
            members,
        };
        self.change_tables(|t| {
            t.blocks.push(block);
            Ok(())
        })?;
        Ok(id)
    }

    /// Import a STEP file: one object per top-level item, an exact OCCT master plus its
    /// document form, on `layer`, numbers in the document's units. One Undo record.
    pub fn import_step(&mut self, path: &std::path::Path, layer: Id) -> Result<Vec<Id>> {
        let objects = self.doc.objects_from_step(path, layer)?;
        objects.into_iter().map(|o| self.add_object(o)).collect()
    }

    /// [`Transaction::import_step`] with the OCCT read done by `reader` (see
    /// [`crate::StepReader`]): the native host passes its supervised worker.
    pub fn import_step_with(
        &mut self,
        path: &std::path::Path,
        layer: Id,
        reader: crate::StepReader<'_>,
    ) -> Result<Vec<Id>> {
        let objects = self.doc.objects_from_step_with(path, layer, reader)?;
        objects.into_iter().map(|o| self.add_object(o)).collect()
    }

    /// Import an STL or OBJ file as MESH objects on `layer` (the app's `_read_stl` /
    /// `_read_obj`). One Undo record. Returns the new objects and the app's note.
    pub fn import_mesh_file(
        &mut self,
        path: &std::path::Path,
        layer: Id,
    ) -> Result<(Vec<Id>, &'static str)> {
        self.import_mesh_file_named(path, layer, &mut |_| String::new())
    }

    /// [`Transaction::import_mesh_file`] naming each new object `name("Mesh")` (the app's
    /// `ctx.next_name(base_name)` inside `add_geometry`).
    pub fn import_mesh_file_named(
        &mut self,
        path: &std::path::Path,
        layer: Id,
        name: &mut dyn FnMut(&str) -> String,
    ) -> Result<(Vec<Id>, &'static str)> {
        let (objects, note) = self.doc.objects_from_mesh_file(path, layer)?;
        let ids = objects
            .into_iter()
            .map(|mut o| {
                o.attributes.name = name("Mesh");
                self.add_object(o)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((ids, note))
    }

    /// Import a foreign file the app's way (import_commands.import_into): `.dxf`,
    /// `.svg`, `.pdf` and `.ai`. Each source layer is found by name or created (top level, the
    /// file's colour); objects without a layer go on `layer`. One Undo record. Returns the
    /// new objects and the app's message; nothing importable is refused with its message.
    pub fn import_foreign(
        &mut self,
        path: &std::path::Path,
        layer: Id,
    ) -> Result<(Vec<Id>, String)> {
        self.import_foreign_named(path, layer, &mut |_| String::new())
    }

    /// [`Transaction::import_foreign`] naming each new object `name(base)` with the item's
    /// planned base name ("Line", "Arc", "Curve", ...), in file order -- the app's
    /// `ctx.add_geometry(geom, base, layer)` -> `next_name(base)`.
    pub fn import_foreign_named(
        &mut self,
        path: &std::path::Path,
        layer: Id,
        namer: &mut dyn FnMut(&str) -> String,
    ) -> Result<(Vec<Id>, String)> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        if !path.is_file() {
            return Err(Error::new(format!("no such file: {}", path.display())));
        }
        let got = match ext.as_deref() {
            Some("dxf") => self.doc.read_dxf(path)?,
            Some("svg") => self.doc.read_svg(path)?,
            Some("cdr") => self.doc.read_cdr(path)?,
            Some("pdf" | "ai") => self.doc.read_pdf_ai(path)?,
            _ => {
                return Err(Error::new(format!(
                    "refused: importing {} is not implemented yet",
                    path.display()
                )))
            }
        };
        let name = crate::dxf_import::basename(path);
        if got.items.is_empty() {
            let mut m = format!("nothing in {name} could be imported");
            if !got.notes.is_empty() {
                m += &format!(". {}", got.notes.join("; "));
            }
            return Err(Error::new(m));
        }
        let mut ids = Vec::with_capacity(got.items.len());
        for item in &got.items {
            let target = match &item.layer {
                Some(l) if !l.is_empty() => match self.doc.layers.iter().find(|x| &x.name == l) {
                    Some(x) => x.id,
                    None => {
                        let [r, g, b] = got.layer_color(l).unwrap_or([0, 0, 0]);
                        self.add_layer(crate::Layer {
                            id: Id::new_random(),
                            name: l.clone(),
                            parent: Id::NIL,
                            color: [r, g, b, 255],
                            visible: true,
                            locked: false,
                            plot_color: None,
                            plot_weight: 0.0,
                        })?
                    }
                },
                _ => layer,
            };
            let mut object = self.doc.new_object(item.geometry.clone(), target)?;
            object.attributes.name = namer(item.base);
            ids.push(self.add_object(object)?);
        }
        Ok((ids, got.summary(path, got.items.len())))
    }

    /// Insert another .3dm/.narwhal: its objects as loose objects (`as_block` None) or as
    /// a new block definition named `name` with one instance placed by row-major `xform`.
    /// OURS (our documented rule): objects keep their layers by full path (missing layers
    /// are created with the file's settings); groups are not carried; a material or
    /// linetype this document does not hold falls back to "by layer", except embedded
    /// Picture materials and images, which travel with the object. The file's block
    /// definitions come along re-keyed (members and nested instances remapped); a definition
    /// whose name this document already uses is renamed to the first free "<name> (2)",
    /// "<name> (3)", ...; the existing definition is never replaced. Exact masters travel
    /// with their objects (re-keyed). Returns the new top-level objects, or the one instance.
    pub fn insert_file(
        &mut self,
        path: &std::path::Path,
        as_block: Option<(&str, [f64; 16])>,
    ) -> Result<Vec<Id>> {
        self.insert_file_full(path, as_block, false)
            .map(|(ids, _)| ids)
    }

    /// [`Transaction::insert_file`] also returning the file's own unit system (openNURBS
    /// ON::LengthUnitSystem); the objects arrive in the file's numbers, unconverted.
    pub fn insert_file_with_units(
        &mut self,
        path: &std::path::Path,
        as_block: Option<(&str, [f64; 16])>,
    ) -> Result<(Vec<Id>, u32)> {
        self.insert_file_full(path, as_block, false)
    }

    /// [`Self::insert_file`], with `layers_by_name` choosing how layers are matched: false
    /// is the full-path rule above; true is Paste's rule (the same as the clipboard
    /// fragment's): a layer is this document's FIRST layer of the same name (any case, at
    /// any depth), and only a name this document lacks creates a layer, under its parent
    /// matched the same way.
    pub fn insert_file_with(
        &mut self,
        path: &std::path::Path,
        as_block: Option<(&str, [f64; 16])>,
        layers_by_name: bool,
    ) -> Result<Vec<Id>> {
        self.insert_file_full(path, as_block, layers_by_name)
            .map(|(ids, _)| ids)
    }

    /// The insert itself: the new ids and the file's own unit system.
    fn insert_file_full(
        &mut self,
        path: &std::path::Path,
        as_block: Option<(&str, [f64; 16])>,
        layers_by_name: bool,
    ) -> Result<(Vec<Id>, u32)> {
        let other = crate::io::open_any(path)?;
        self.insert_document_full(other, as_block, layers_by_name)
    }

    /// Insert an asset [`Document::prepare_placed_insert`] read and moved on a worker: its
    /// objects as they are (already placed), layers matched by full path as
    /// [`Self::insert_file_with_units`] does. Refused by name when this document's units are
    /// no longer the ones it was placed for (the caller then inserts synchronously).
    pub fn insert_prepared(&mut self, prepared: PreparedInsert) -> Result<Vec<Id>> {
        if self.doc.units().0 != prepared.doc_units {
            return Err(Error::new(
                "refused: the document units changed while the asset was being placed",
            ));
        }
        self.insert_document_full(prepared.other, None, false)
            .map(|(ids, _)| ids)
    }

    fn insert_document_full(
        &mut self,
        other: Document,
        as_block: Option<(&str, [f64; 16])>,
        layers_by_name: bool,
    ) -> Result<(Vec<Id>, u32)> {
        let file_units = other.units().0;
        if other.object_ids().is_empty() {
            return Err(Error::new("refused: the file holds no objects to insert"));
        }
        // the file's block definitions, re-keyed; a name this document already uses takes
        // the first free "<name> (2)", "<name> (3)", ... (OURS)
        let mut definitions: std::collections::HashMap<Id, Id> = std::collections::HashMap::new();
        let mut taken: std::collections::HashSet<String> =
            self.doc.blocks.iter().map(|b| b.name.clone()).collect();
        let mut new_blocks = Vec::new();
        for b in other.blocks() {
            let name = if taken.contains(&b.name) {
                (2..)
                    .map(|n| format!("{} ({n})", b.name))
                    .find(|n| !taken.contains(n))
                    .expect("a free name")
            } else {
                b.name.clone()
            };
            taken.insert(name.clone());
            let id = Id::new_random();
            definitions.insert(b.id, id);
            new_blocks.push(crate::BlockDefinition {
                id,
                name,
                members: Vec::new(),
            });
        }
        if !new_blocks.is_empty() {
            let added = new_blocks.clone();
            self.change_tables(|t| {
                t.blocks.extend(added);
                Ok(())
            })?;
        }
        let mut picture_materials = std::collections::HashMap::new();
        let mut objects: std::collections::HashMap<Id, Id> = std::collections::HashMap::new();
        let mut made = Vec::new();
        for id in other.object_ids().to_vec() {
            let o = other
                .object(id)
                .ok_or_else(|| Error::new("no such object"))?;
            let path = other
                .layer_full_path(o.attributes.layer)
                .ok_or_else(|| Error::new("the file's object names a missing layer"))?;
            let layer = if layers_by_name {
                self.layer_for_name(&other, o.attributes.layer)?
            } else {
                self.layer_for_path(&other, &path)?
            };
            let mut copy = other.duplicate_object(id)?;
            copy.attributes.layer = layer;
            copy.attributes.groups.clear();
            // An embedded texture is part of the copied object, not an external path.
            // Re-key the material even on UUID collision; never bind a foreign picture
            // to an unrelated destination material or overwrite its embedded image.
            if let Some((image_name, image)) = other.picture_image(id)? {
                let source = other.object_material(id, None)?.expect("picture material");
                let material = if let Some(material) = picture_materials.get(&source.id) {
                    *material
                } else {
                    let mut material = source.clone();
                    material.id = Id::new_random();
                    material.texture = (0..)
                        .map(|n| {
                            if n == 0 {
                                image_name.to_string()
                            } else {
                                format!("{image_name} ({n})")
                            }
                        })
                        .find(|name| {
                            self.doc
                                .embedded_file(name)
                                .is_none_or(|e| &*e.bytes == image)
                        })
                        .expect("a free embedded name");
                    material.name = (0..)
                        .map(|n| {
                            if n == 0 {
                                source.name.clone()
                            } else {
                                format!("{} ({n})", source.name)
                            }
                        })
                        .find(|name| !self.doc.materials.iter().any(|m| m.name == *name))
                        .expect("a free material name");
                    let new_id = material.id;
                    let embedded = crate::EmbeddedFile {
                        name: material.texture.clone(),
                        bytes: image.into(),
                    };
                    self.change_tables(|t| {
                        if !t.embedded.iter().any(|e| e.name == embedded.name) {
                            t.embedded.push(embedded);
                        }
                        t.materials.push(material);
                        Ok(())
                    })?;
                    picture_materials.insert(source.id, new_id);
                    new_id
                };
                copy.attributes.material = material;
                copy.attributes.material_source = crate::SOURCE_OBJECT;
            }
            if copy.attributes.material != Id::NIL
                && !self
                    .doc
                    .materials
                    .iter()
                    .any(|m| m.id == copy.attributes.material)
            {
                copy.attributes.material = Id::NIL;
                copy.attributes.material_source = crate::SOURCE_LAYER;
            }
            if copy.attributes.linetype != Id::NIL
                && !self
                    .doc
                    .linetypes
                    .iter()
                    .any(|l| l.id == copy.attributes.linetype)
            {
                copy.attributes.linetype = Id::NIL;
                copy.attributes.linetype_source = crate::SOURCE_LAYER;
            }
            if let Some(i) = &o.geometry.instance {
                let definition = *definitions.get(&i.definition).ok_or_else(|| {
                    Error::new("the file's block instance names a missing definition")
                })?;
                let mut bytes: std::sync::Arc<[u8]> =
                    crate::ffi::build_instance(&definition.0, &i.xform)?.into();
                for (k, v) in &o.geometry.user_strings {
                    bytes = crate::ffi::set_user_string(&bytes, k, Some(v))?.into();
                }
                copy.geometry = crate::geometry_from(bytes)?;
            }
            let new = self.add_object(copy)?;
            objects.insert(id, new);
            if o.attributes.mode != MODE_BLOCK_MEMBER {
                made.push(new);
            }
        }
        if !new_blocks.is_empty() {
            let members: Vec<(Id, Vec<Id>)> = other
                .blocks()
                .iter()
                .map(|b| {
                    (
                        definitions[&b.id],
                        b.members
                            .iter()
                            .filter_map(|m| objects.get(m).copied())
                            .collect(),
                    )
                })
                .collect();
            self.change_tables(|t| {
                for (id, list) in members {
                    if let Some(b) = t.blocks.iter_mut().find(|b| b.id == id) {
                        b.members = list;
                    }
                }
                Ok(())
            })?;
        }
        if made.is_empty() {
            return Err(Error::new(
                "refused: the file holds only block definitions, no objects to insert",
            ));
        }
        let Some((name, xform)) = as_block else {
            return Ok((made, file_units));
        };
        let (_, instance) = self.create_block(name, [0.0; 3], &made)?;
        let placed = self.doc.transformed_object(instance, &xform)?;
        self.replace_object(placed)?;
        Ok((vec![instance], file_units))
    }

    /// This document's first layer named like `source` (case-insensitive, any depth); when
    /// none is, a copy of `source` under its parent matched the same way.
    fn layer_for_name(&mut self, other: &Document, source: Id) -> Result<Id> {
        let layer = other
            .layer(source)
            .ok_or_else(|| Error::new("the file's object names a missing layer"))?;
        let wanted = layer.name.to_lowercase();
        if let Some(l) = self
            .doc
            .layers
            .iter()
            .find(|l| l.name.to_lowercase() == wanted)
        {
            return Ok(l.id);
        }
        let parent = if layer.parent == Id::NIL {
            Id::NIL
        } else {
            self.layer_for_name(other, layer.parent)?
        };
        let copy = Layer {
            id: Id::new_random(),
            parent,
            ..layer.clone()
        };
        self.add_layer(copy)
    }

    /// This document's layer at `path` ("A::B"), creating missing ones like the file's.
    fn layer_for_path(&mut self, other: &Document, path: &str) -> Result<Id> {
        let mut parent = Id::NIL;
        let mut prefix = String::new();
        for name in path.split("::") {
            if !prefix.is_empty() {
                prefix.push_str("::");
            }
            prefix.push_str(name);
            parent = match self.doc.layer_by_path(&prefix) {
                Some(id) => id,
                None => {
                    let source = other
                        .layer_by_path(&prefix)
                        .and_then(|id| other.layer(id))
                        .ok_or_else(|| Error::new("the file's layer path is missing"))?;
                    let layer = Layer {
                        id: Id::new_random(),
                        parent,
                        ..source.clone()
                    };
                    self.add_layer(layer)?
                }
            };
        }
        Ok(parent)
    }

    /// Purge: delete every unused block definition (with its members; nested definitions
    /// freed by that too), layer (no objects, no sublayers, not current; one is kept),
    /// material and linetype (named by no object or layer). One Undo record.
    pub fn purge(&mut self) -> Result<crate::PurgeReport> {
        self.purge_tables(crate::PurgeTables {
            groups: false,
            ..Default::default()
        })
    }

    /// Purge the chosen tables only (the Purge command's per-table options). Groups
    /// go when no object is in them.
    pub fn purge_tables(&mut self, tables: crate::PurgeTables) -> Result<crate::PurgeReport> {
        let mut report = crate::PurgeReport::default();
        if tables.blocks {
            report.blocks = self.purge_blocks()?;
        }
        if tables.layers {
            report.layers = self.purge_layers()?;
        }
        if tables.materials {
            report.materials = self.purge_materials()?;
        }
        if tables.linetypes {
            report.linetypes = self.purge_linetypes()?;
        }
        if tables.groups {
            report.groups = self.purge_groups()?;
        }
        Ok(report)
    }

    /// Groups without any member: hidden, locked and block member objects count.
    pub(crate) fn purge_groups(&mut self) -> Result<Vec<Id>> {
        let doc = &*self.doc;
        let used: std::collections::HashSet<Id> = doc
            .objects
            .values()
            .flat_map(|o| o.attributes.groups.iter().copied())
            .collect();
        let gone: Vec<Id> = doc
            .groups
            .iter()
            .map(|g| g.id)
            .filter(|id| !used.contains(id))
            .collect();
        for id in &gone {
            self.delete_group(*id)?;
        }
        Ok(gone)
    }

    /// Block definitions no instance names, nested ones freed by that too.
    pub(crate) fn purge_blocks(&mut self) -> Result<Vec<Id>> {
        let mut gone = Vec::new();
        loop {
            let used: std::collections::HashSet<Id> = self
                .doc
                .objects
                .values()
                .filter_map(|o| o.geometry.instance.as_ref().map(|i| i.definition))
                .collect();
            let Some(block) = self
                .doc
                .blocks
                .iter()
                .find(|b| !used.contains(&b.id))
                .cloned()
            else {
                return Ok(gone);
            };
            for m in &block.members {
                if self.doc.object(*m).is_some() {
                    self.delete_object(*m)?;
                }
            }
            self.change_tables(|t| {
                t.blocks.retain(|b| b.id != block.id);
                Ok(())
            })?;
            gone.push(block.id);
        }
    }

    /// Layers with no objects and no sublayers that are not current; one is kept.
    pub(crate) fn purge_layers(&mut self) -> Result<Vec<Id>> {
        let mut gone = Vec::new();
        loop {
            let doc = &*self.doc;
            let unused = doc.layers.iter().map(|l| l.id).find(|id| {
                doc.layers.len() > 1
                    && *id != doc.current_layer
                    && !doc.layers.iter().any(|c| c.parent == *id)
                    && !doc.objects.values().any(|o| o.attributes.layer == *id)
            });
            let Some(id) = unused else { return Ok(gone) };
            self.delete_layer(id)?;
            gone.push(id);
        }
    }

    /// Materials no object and no layer names.
    pub(crate) fn purge_materials(&mut self) -> Result<Vec<Id>> {
        let doc = &*self.doc;
        let gone: Vec<Id> = doc
            .materials
            .iter()
            .map(|m| m.id)
            .filter(|id| {
                !doc.objects.values().any(|o| o.attributes.material == *id)
                    && !doc.layer_materials.values().any(|m| m == id)
            })
            .collect();
        self.change_tables(|t| {
            t.materials.retain(|m| !gone.contains(&m.id));
            Ok(())
        })?;
        Ok(gone)
    }

    /// Linetypes no object and no layer names.
    pub(crate) fn purge_linetypes(&mut self) -> Result<Vec<Id>> {
        let doc = &*self.doc;
        let gone: Vec<Id> = doc
            .linetypes
            .iter()
            .map(|l| l.id)
            .filter(|id| {
                !doc.objects.values().any(|o| o.attributes.linetype == *id)
                    && !doc.layer_linetypes.values().any(|l| l == id)
            })
            .collect();
        self.change_tables(|t| {
            t.linetypes.retain(|l| !gone.contains(&l.id));
            Ok(())
        })?;
        Ok(gone)
    }

    /// Commit: one Undo record, or none when nothing changed. Returns whether one was made.
    pub fn commit(mut self) -> bool {
        self.finished = true;
        let changes = std::mem::take(&mut self.changes);
        if changes.is_empty() {
            return false;
        }
        let name = std::mem::take(&mut self.name);
        self.doc.history.push(Record {
            name,
            changes,
            state: 0,
        });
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

/// Set or remove `key`. A .3dm file compares user text keys without case, so two spellings
/// of one key would be merged on save: the written one takes the place of the old one.
fn set_text(list: &mut Vec<(String, String)>, key: &str, value: Option<&str>) {
    let at = list.iter().position(|(k, _)| crate::same_text_key(k, key));
    list.retain(|(k, _)| !crate::same_text_key(k, key));
    if let Some(v) = value {
        let at = at.unwrap_or(list.len());
        list.insert(at, (key.to_owned(), v.to_owned()));
    }
}

fn unique_names<'a>(names: impl Iterator<Item = &'a str>, what: &str) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for n in names {
        if n.is_empty() {
            return Err(Error::new(format!("refused: a {what} needs a name")));
        }
        if !seen.insert(n) {
            return Err(Error::new(format!("refused: two {what}s named \"{n}\"")));
        }
    }
    Ok(())
}

fn translation(t: [f64; 3]) -> [f64; 16] {
    [
        1.0, 0.0, 0.0, t[0], 0.0, 1.0, 0.0, t[1], 0.0, 0.0, 1.0, t[2], 0.0, 0.0, 0.0, 1.0,
    ]
}
