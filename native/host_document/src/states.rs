// SPDX-License-Identifier: GPL-3.0-or-later
//! Layer states, named selections and named positions, stored in the file.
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
const POSITIONS_KEY: &str = "Narwhal3D:NamedPositions";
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
    /// The full path of a layer this document does not have (`layer` is then `Id::NIL`):
    /// an imported state keeps it, so a layer made later under that path is found.
    pub path: Option<String>,
}

/// A named layer state.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerState {
    pub name: String,
    pub layers: Vec<LayerSetting>,
}

/// What one layer state became on import.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedLayerState {
    /// Its name here: the file's name, or that with a number when it was taken.
    pub name: String,
    pub name_in_file: String,
    /// Full paths of its layers that this document does not have.
    pub missing: Vec<String>,
    /// Entries for layers that the file itself no longer has; there is nothing to match.
    pub nameless: usize,
}

/// A named selection.
#[derive(Clone, Debug, PartialEq)]
pub struct NamedSelection {
    pub name: String,
    pub objects: Vec<Id>,
}

/// Where one object was: three of its defining points, and sums over all of them that
/// stay the same under a rigid motion (so that a scaled or reshaped object is told apart).
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedObject {
    pub id: Id,
    /// How many defining points the object had.
    pub count: usize,
    /// The indices of the three points in `at`.
    pub anchor: [usize; 3],
    pub at: [[f64; 3]; 3],
    pub check: Vec<f64>,
}

/// A named position.
#[derive(Clone, Debug, PartialEq)]
pub struct NamedPosition {
    pub name: String,
    pub objects: Vec<PlacedObject>,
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
                            path: l.get("path").and_then(Value::as_str).map(str::to_owned),
                        })
                    })
                    .collect();
                Some(LayerState { name, layers })
            })
            .collect()
    }
    /// The layer that a saved setting is about, if this document has it.
    fn layer_of_setting(&self, s: &LayerSetting) -> Option<Id> {
        match &s.path {
            Some(path) => self.layer_by_path(path),
            None => self.layer(s.layer).map(|l| l.id),
        }
    }
    /// The full paths of the layers in state `name` that this document does not have, as far
    /// as the state knows them (an imported one does).
    pub fn layer_state_missing(&self, name: &str) -> Vec<String> {
        let state = self.layer_states().into_iter().find(|s| s.name == name);
        let layers = state.map_or_else(Vec::new, |s| s.layers);
        layers
            .into_iter()
            .filter(|s| self.layer_of_setting(s).is_none())
            .filter_map(|s| s.path)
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
    /// The file's named positions (malformed entries are skipped).
    pub fn named_positions(&self) -> Vec<NamedPosition> {
        let Some(Value::Array(list)) = reserved(self, POSITIONS_KEY) else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|s| {
                Some(NamedPosition {
                    name: s.get("name")?.as_str()?.to_owned(),
                    objects: s
                        .get("objects")?
                        .as_array()?
                        .iter()
                        .filter_map(placed_of)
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

fn placed_of(v: &Value) -> Option<PlacedObject> {
    let numbers =
        |v: &Value| -> Option<Vec<f64>> { v.as_array()?.iter().map(Value::as_f64).collect() };
    let anchor: Vec<usize> = v
        .get("anchor")?
        .as_array()?
        .iter()
        .filter_map(|x| x.as_u64().map(|x| x as usize))
        .collect();
    let at: Vec<[f64; 3]> = v
        .get("at")?
        .as_array()?
        .iter()
        .filter_map(|p| numbers(p)?.try_into().ok())
        .collect();
    Some(PlacedObject {
        id: id_of(v.get("id")?)?,
        count: v.get("count")?.as_u64()? as usize,
        anchor: anchor.try_into().ok()?,
        at: at.try_into().ok()?,
        check: numbers(v.get("check")?)?,
    })
}

fn setting_json(l: &LayerSetting) -> Value {
    let mut v = json!({
        "layer": l.layer.to_uuid_string(), "visible": l.visible, "locked": l.locked, "color": l.color,
    });
    if let Some(path) = &l.path {
        v["path"] = json!(path);
    }
    v
}

fn states_json(states: &[LayerState]) -> String {
    Value::Array(
        states
            .iter()
            .map(|s| {
                json!({
                    "name": s.name,
                    "layers": s.layers.iter().map(setting_json).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
    .to_string()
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
                path: None,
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
            let doc = self.document();
            let Some(layer) = doc.layer_of_setting(&s).and_then(|id| doc.layer(id)) else {
                continue;
            };
            let layer = layer.clone();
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
    /// Add the layer states of `file` to this document's. A layer is the one with the same
    /// full path, never one that only has the same name or id. One this document does not
    /// have stays in the state by its path. OURS: a name that is taken gets the first free
    /// number, "Draft (2)"; the states already here are not touched.
    pub fn import_layer_states(&mut self, file: &Document) -> Result<Vec<ImportedLayerState>> {
        let mut states = self.document().layer_states();
        let mut done = Vec::new();
        for state in file.layer_states() {
            let name_in_file = state.name;
            let mut name = name_in_file.clone();
            let mut n = 2;
            while states.iter().any(|s| s.name == name) {
                name = format!("{name_in_file} ({n})");
                n += 1;
            }
            let mut layers = Vec::new();
            let (mut missing, mut nameless) = (Vec::new(), 0);
            for s in state.layers {
                let Some(path) = s.path.or_else(|| file.layer_full_path(s.layer)) else {
                    nameless += 1;
                    continue;
                };
                let (layer, path) = match self.document().layer_by_path(&path) {
                    Some(id) => (id, None),
                    None => {
                        missing.push(path.clone());
                        (Id::NIL, Some(path))
                    }
                };
                layers.push(LayerSetting { layer, path, ..s });
            }
            states.push(LayerState {
                name: name.clone(),
                layers,
            });
            done.push(ImportedLayerState {
                name,
                name_in_file,
                missing,
                nameless,
            });
        }
        if done.is_empty() {
            return Err(Error::new("the file has no layer states"));
        }
        self.set_reserved_text(LAYER_STATES_KEY, Some(&states_json(&states)))?;
        Ok(done)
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
    /// Replace the file's named positions (names unique and non-empty).
    pub fn set_named_positions(&mut self, list: &[NamedPosition]) -> Result<()> {
        for (k, p) in list.iter().enumerate() {
            if p.name.is_empty() || list[..k].iter().any(|q| q.name == p.name) {
                return Err(Error::new(
                    "refused: named positions need their own non-empty names",
                ));
            }
        }
        let json = Value::Array(
            list.iter()
                .map(|p| {
                    let objects: Vec<Value> = p
                        .objects
                        .iter()
                        .map(|o| {
                            json!({
                                "id": o.id.to_uuid_string(), "count": o.count,
                                "anchor": o.anchor, "at": o.at, "check": o.check,
                            })
                        })
                        .collect();
                    json!({"name": p.name, "objects": objects})
                })
                .collect(),
        )
        .to_string();
        self.set_reserved_text(POSITIONS_KEY, (!list.is_empty()).then_some(json.as_str()))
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
