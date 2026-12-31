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
        self.auto_cplane_lift();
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
        self.auto_cplane_pause();
        self.sync_history_cplanes();
        self.sync();
        Ok(changed)
    }
    pub(super) fn sync_history_cplanes(&mut self) {
        self.auto_cplane_refresh();
    }
}
