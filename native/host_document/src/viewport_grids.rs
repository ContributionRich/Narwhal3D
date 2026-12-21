// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-viewport Grid settings are table changes in the ONE document history (the
//! Grid / SnapSize commands). OURS: reserved document text, one JSON value per saved
//! layout pane slot; the host validates the values (ui_core `grid_settings`).
use crate::{Document, Error, Result, Transaction};
const KEY: &str = "Narwhal3D:ViewportGrids";
fn check(json: &str) -> Result<()> {
    let v: serde_json::Value = serde_json::from_str(json)
        .map_err(|_| Error::new("refused: viewport grids are not JSON"))?;
    match v.as_array() {
        Some(a) if !a.is_empty() && a.len() <= 64 => Ok(()),
        _ => Err(Error::new("refused: invalid viewport grids")),
    }
}
impl Document {
    /// Store the grids WITHOUT an Undo step (SnapSize is not one); the document is
    /// marked modified so the change is saved.
    pub fn bind_viewport_grids(&mut self, json: &str) -> Result<()> {
        check(json)?;
        if let Some((_, v)) = self.document_text.iter_mut().find(|(k, _)| k == KEY) {
            *v = json.into();
        } else {
            self.document_text.push((KEY.into(), json.into()));
        }
        self.modified = true;
        Ok(())
    }
    /// The stored per-pane grid settings as a JSON array, when any were set.
    pub fn viewport_grids(&self) -> Option<&str> {
        self.document_text
            .iter()
            .find(|(k, _)| k == KEY)
            .map(|(_, v)| v.as_str())
    }
}
impl Transaction<'_> {
    /// Replace every pane's grid settings (a JSON array) as one Undo step.
    pub fn set_viewport_grids(&mut self, json: &str) -> Result<()> {
        check(json)?;
        self.set_reserved_text(KEY, Some(json))
    }
}
