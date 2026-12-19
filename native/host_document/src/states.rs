// SPDX-License-Identifier: GPL-3.0-or-later
//! Layer states and named selections, stored in the file.
//!
//! OURS (our own storage): openNURBS has no portable table for either, so each is one
//! reserved document user text entry holding JSON -- `Narwhal3D:LayerStates` and
//! `Narwhal3D:NamedSelections` -- kept out of [`Document::document_user_text`]. Saving,
//! deleting and restoring a layer state are one Undo record each; saving or deleting a
//! named selection is one record; restoring a selection changes only the selection (which
//! is not part of Undo).
use crate::{Color, Document, Error, Id, Result, Transaction};
use serde_json::{json, Value};

const LAYER_STATES_KEY: &str = "Narwhal3D:LayerStates";
const SELECTIONS_KEY: &str = "Narwhal3D:NamedSelections";
/// The native host's viewport layout (OURS: JSON of each pane's rectangle, camera and
/// construction plane), saved with the document like the reference application saves its viewports.
const VIEWPORTS_KEY: &str = "Narwhal3D:Viewports";

/// One layer's remembered settings.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerSetting {
    pub layer: Id,
    pub visible: bool,
    pub locked: bool,
    pub color: Color,
}

/// A named layer state.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerState {
    pub name: String,
    pub layers: Vec<LayerSetting>,
}

/// A named selection.
#[derive(Clone, Debug, PartialEq)]
pub struct NamedSelection {
    pub name: String,
    pub objects: Vec<Id>,
}

fn reserved(doc: &Document, key: &str) -> Option<Value> {
    doc.document_text
        .iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| serde_json::from_str(v).ok())
}

fn id_of(v: &Value) -> Option<Id> {
    v.as_str().and_then(Id::parse_uuid)
}

impl Document {
    /// The saved viewport layout (the host's JSON), if the file has one.
    pub fn viewport_layout(&self) -> Option<&str> {
        self.document_text
            .iter()
            .find(|(k, _)| k == VIEWPORTS_KEY)
            .map(|(_, v)| v.as_str())
    }

    /// Records the viewport layout for the next save. View state is not an edit: no Undo
    /// record and the document does not become modified (OURS).
    pub fn set_viewport_layout(&mut self, json: &str) {
        match self
            .document_text
            .iter_mut()
            .find(|(k, _)| k == VIEWPORTS_KEY)
        {
            Some((_, v)) => *v = json.to_owned(),
            None => self
                .document_text
                .push((VIEWPORTS_KEY.to_owned(), json.to_owned())),
        }
    }

    /// The file's layer states (malformed entries are skipped).
    pub fn layer_states(&self) -> Vec<LayerState> {
        let Some(Value::Array(states)) = reserved(self, LAYER_STATES_KEY) else {
            return Vec::new();
        };
        states
            .iter()
            .filter_map(|s| {
                let name = s.get("name")?.as_str()?.to_owned();
                let layers = s
                    .get("layers")?
                    .as_array()?
                    .iter()
                    .filter_map(|l| {
                        let c = l.get("color")?.as_array()?;
                        let color: Vec<u8> = c
                            .iter()
                            .filter_map(|v| v.as_u64().map(|x| x as u8))
                            .collect();
                        Some(LayerSetting {
                            layer: id_of(l.get("layer")?)?,
                            visible: l.get("visible")?.as_bool()?,
                            locked: l.get("locked")?.as_bool()?,
                            color: color.try_into().ok()?,
                        })
                    })
                    .collect();
                Some(LayerState { name, layers })
            })
            .collect()
    }
    /// The file's named selections (malformed entries are skipped).
    pub fn named_selections(&self) -> Vec<NamedSelection> {
        let Some(Value::Array(list)) = reserved(self, SELECTIONS_KEY) else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|s| {
                Some(NamedSelection {
                    name: s.get("name")?.as_str()?.to_owned(),
                    objects: s
                        .get("objects")?
                        .as_array()?
                        .iter()
                        .filter_map(id_of)
                        .collect(),
                })
            })
            .collect()
    }
    /// Select exactly the named selection's objects that still exist; returns how many.
    /// Refused by name when there is no such selection.
    pub fn restore_named_selection(&mut self, name: &str) -> Result<usize> {
        let set = self
            .named_selections()
            .into_iter()
            .find(|s| s.name == name)
            .ok_or_else(|| Error::new(format!("no named selection \"{name}\"")))?;
        self.clear_selection();
        let mut n = 0;
        for id in set.objects {
            if self.object(id).is_some() && self.select(id, true) {
                n += 1;
            }
        }
        Ok(n)
    }
}

fn states_json(states: &[LayerState]) -> String {
    Value::Array(states.iter().map(|s| json!({
        "name": s.name,
        "layers": s.layers.iter().map(|l| json!({
            "layer": l.layer.to_uuid_string(), "visible": l.visible, "locked": l.locked, "color": l.color,
        })).collect::<Vec<_>>(),
    })).collect()).to_string()
}

fn selections_json(list: &[NamedSelection]) -> String {
    Value::Array(
        list.iter()
            .map(|s| {
                json!({
                    "name": s.name,
                    "objects": s.objects.iter().map(|i| i.to_uuid_string()).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
    .to_string()
}

impl Transaction<'_> {
    /// Save every layer's visibility, lock and colour as layer state `name` (replacing a
    /// state of that name).
    pub fn save_layer_state(&mut self, name: &str) -> Result<()> {
        if name.is_empty() {
            return Err(Error::new("refused: a layer state needs a name"));
        }
        let layers = self
            .document()
            .layers()
            .iter()
            .map(|l| LayerSetting {
                layer: l.id,
                visible: l.visible,
                locked: l.locked,
                color: l.color,
            })
            .collect();
        let mut states = self.document().layer_states();
        states.retain(|s| s.name != name);
        states.push(LayerState {
            name: name.to_owned(),
            layers,
        });
        self.set_reserved_text(LAYER_STATES_KEY, Some(&states_json(&states)))
    }
    /// Restore layer state `name` onto the layers that still exist; layers made since keep
    /// their settings. Returns how many layers changed.
    pub fn restore_layer_state(&mut self, name: &str) -> Result<usize> {
        let state = self
            .document()
            .layer_states()
            .into_iter()
            .find(|s| s.name == name)
            .ok_or_else(|| Error::new(format!("no layer state \"{name}\"")))?;
        let mut changed = 0;
        for s in state.layers {
            let Some(layer) = self.document().layer(s.layer).cloned() else {
                continue;
            };
            let new = crate::Layer {
                visible: s.visible,
                locked: s.locked,
                color: s.color,
                ..layer.clone()
            };
            if new != layer {
                self.set_layer(new)?;
                changed += 1;
            }
        }
        Ok(changed)
    }
    /// Delete layer state `name`.
    pub fn delete_layer_state(&mut self, name: &str) -> Result<()> {
        let mut states = self.document().layer_states();
        let before = states.len();
        states.retain(|s| s.name != name);
        if states.len() == before {
            return Err(Error::new(format!("no layer state \"{name}\"")));
        }
        let text = if states.is_empty() {
            None
        } else {
            Some(states_json(&states))
        };
        self.set_reserved_text(LAYER_STATES_KEY, text.as_deref())
    }
    /// Save the current selection as named selection `name` (replacing one of that name).
    /// An empty selection is refused.
    pub fn save_named_selection(&mut self, name: &str) -> Result<()> {
        if name.is_empty() {
            return Err(Error::new("refused: a named selection needs a name"));
        }
        let objects: Vec<Id> = self
            .document()
            .object_ids()
            .iter()
            .copied()
            .filter(|id| self.document().selection().contains(id))
            .collect();
        if objects.is_empty() {
            return Err(Error::new("refused: nothing is selected"));
        }
        let mut list = self.document().named_selections();
        list.retain(|s| s.name != name);
        list.push(NamedSelection {
            name: name.to_owned(),
            objects,
        });
        self.set_reserved_text(SELECTIONS_KEY, Some(&selections_json(&list)))
    }
    /// Delete named selection `name`.
    pub fn delete_named_selection(&mut self, name: &str) -> Result<()> {
        let mut list = self.document().named_selections();
        let before = list.len();
        list.retain(|s| s.name != name);
        if list.len() == before {
            return Err(Error::new(format!("no named selection \"{name}\"")));
        }
        let text = if list.is_empty() {
            None
        } else {
            Some(selections_json(&list))
        };
        self.set_reserved_text(SELECTIONS_KEY, text.as_deref())
    }
}
