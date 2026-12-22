// SPDX-License-Identifier: GPL-3.0-or-later
//! One-history entry point for active-pane CPlane producers. No pane-local Undo stack; producers live in `cplane.rs`.
use super::App;
impl App {
    /// Producers (World, Origin, 3Point, View, Object) submit their final frame here.
    /// Validation and before/after snapshots belong to the document transaction.
    pub fn set_viewport_cplane(
        &mut self,
        pane: usize,
        plane: narwhal_host_document::ViewportCPlane,
    ) -> Result<bool, String> {
        if pane >= self.scene.views.len() {
            return Err("CPlane: no such viewport".into());
        }
        let current: Vec<_> = self.scene.views.iter().map(|v| v.camera.cplane).collect();
        let authority = self
            .history
            .authority
            .as_mut()
            .ok_or("CPlane: no native document")?;
        authority
            .doc
            .bind_viewport_cplanes(&current)
            .map_err(|e| e.message().to_string())?;
        let mut tx = authority.doc.begin("CPlane");
        tx.set_viewport_cplane(pane, plane)
            .map_err(|e| e.message().to_string())?;
        let changed = tx.commit();
        self.sync_history_cplanes();
        self.sync();
        Ok(changed)
    }
    pub(super) fn sync_history_cplanes(&mut self) {
        if let Some(planes) = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.viewport_cplanes())
        {
            for (pane, plane) in self.scene.views.iter_mut().zip(planes) {
                pane.camera.cplane = plane;
            }
            self.sync_cplane();
        }
    }
}
