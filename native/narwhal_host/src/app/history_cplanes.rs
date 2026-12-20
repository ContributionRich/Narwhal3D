// SPDX-License-Identifier: GPL-3.0-or-later
//! One-history entry point for active-pane CPlane producers. No pane-local Undo stack.
use super::App;
use crate::camera::{CPLANE_FRONT, CPLANE_RIGHT, CPLANE_TOP};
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
    pub(super) fn history_cplane_command(&mut self, line: &str) -> Option<Result<(), String>> {
        let words: Vec<_> = line.split_whitespace().collect();
        if !words.first().is_some_and(|w| {
            w.trim_start_matches(['_', '-', '!'])
                .eq_ignore_ascii_case("cplane")
        }) {
            return None;
        }
        let plane = match words.as_slice() {
            [_, world, name] if world.eq_ignore_ascii_case("world") => {
                if name.eq_ignore_ascii_case("top") {
                    Some(CPLANE_TOP)
                } else if name.eq_ignore_ascii_case("front") {
                    Some(CPLANE_FRONT)
                } else if name.eq_ignore_ascii_case("right") {
                    Some(CPLANE_RIGHT)
                } else {
                    None
                }
            }
            _ => None,
        };
        Some(match plane {
            Some(p)=>self.set_viewport_cplane(self.scene.active,p).map(|_|()),
            None=>Err("CPlane: this build supports World Top, World Front and World Right; other construction modes are not implemented yet".into()),
        })
    }
}
