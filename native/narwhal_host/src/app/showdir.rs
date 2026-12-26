// SPDX-License-Identifier: GPL-3.0-or-later
//! ShowDir / ShowDirOff, run by the host itself (NEW in the native host; `shape_cmds`
//! picks ShowDir's objects). ShowDir adds objects to a persistent direction display:
//! the very arrows `Dir` draws (`dir::row_of`: curve tangents of the exact NURBS,
//! surface normals `du x dv`, a solid's exact OCCT outward face normals). They are
//! display wires only -- never saved, never selectable -- and are re-evaluated on the
//! exact geometry whenever the document changes, so they follow Flip, Dir and every
//! transform. ShowDirOff turns the display off.
//!
//! OURS (intended, reported): command line only (the direction-analysis panel's U / V,
//! Reverse, Swap UV and colour controls are not implemented yet; flipping is the Flip
//! and Dir commands'); a deleted or hidden object drops its arrows (they come back if
//! it is shown again while the display is on); ShowDirOff with nothing shown says so
//! and changes nothing; an object with no direction to show is refused by name.
use super::{App, Changed};
use crate::tess::P3;
use narwhal_host_document as hd;

/// The persistent direction display.
#[derive(Clone, Debug, Default)]
pub(super) struct ShowDir {
    pub ids: Vec<hd::Id>,
    /// The document revision and objects the wires were made for.
    stamp: Option<(u64, Vec<hd::Id>)>,
    pub wires: Vec<Vec<P3>>,
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// ShowDir on `names` (document names): each is added to the display, or refused
    /// by name. The message.
    pub(super) fn showdir_add(&mut self, names: &[String]) -> String {
        let mut added = 0;
        let mut notes = Vec::new();
        for n in names {
            let Some(o) = self.scene.doc.objects.iter().find(|o| &o.id_string() == n) else {
                notes.push(format!("{n}: no longer in the document"));
                continue;
            };
            let id = hd::Id(o.id);
            match self.dir_row(id, n.clone()) {
                Ok(_) => {
                    if !self.showdir.ids.contains(&id) {
                        self.showdir.ids.push(id);
                        added += 1;
                    }
                }
                Err(e) => notes.push(format!("{n} {e}")),
            }
        }
        self.showdir.stamp = None;
        let mut msg = format!(
            "ShowDir: showing the direction of {added} object{}",
            if added == 1 { "" } else { "s" }
        );
        if !notes.is_empty() {
            msg.push_str(&format!("; {}", notes.join("; ")));
        }
        msg
    }

    /// ShowDirOff: the display is turned off.
    pub(super) fn showdir_off(&mut self) -> Changed {
        self.hud.cmd.set_last("ShowDirOff");
        let msg = if self.showdir.ids.is_empty() {
            "ShowDirOff: no direction display is on".to_string()
        } else {
            let k = self.showdir.ids.len();
            self.showdir = ShowDir::default();
            format!(
                "ShowDirOff: direction display off for {k} object{}",
                if k == 1 { "" } else { "s" }
            )
        };
        self.hud.cmd.message(msg);
        self.sync();
        quiet()
    }

    /// The display's arrows, re-made from the exact geometry when the document changed.
    pub(super) fn showdir_refresh(&mut self) {
        if self.showdir.ids.is_empty() {
            self.showdir.wires.clear();
            return;
        }
        let revision = self
            .history
            .authority
            .as_ref()
            .map_or(0, |a| a.doc.revision());
        // A deleted or hidden object is not in the shown document: no row, no arrows.
        let shown = self.showdir.ids.clone();
        let stamp = Some((revision, shown.clone()));
        if self.showdir.stamp == stamp {
            return;
        }
        let mut wires = Vec::new();
        for id in shown {
            if let Ok(r) = self.dir_row(id, String::new()) {
                wires.extend(r.arrows);
            }
        }
        self.showdir.wires = wires;
        self.showdir.stamp = stamp;
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l == line)
    }
    /// Every arrow's sign along `axis` (they all agree).
    fn sign(a: &App, axis: usize) -> f64 {
        let w = &a.showdir.wires;
        assert!(!w.is_empty());
        let s: Vec<f64> = w
            .iter()
            .map(|l| (l[1][axis] - l[0][axis]).signum())
            .collect();
        assert!(s.iter().all(|v| *v == s[0]), "{s:?}");
        s[0]
    }

    /// A line's arrows point start -> end, stay after the command, reverse after Flip,
    /// follow a Move, drop on Hide; ShowDirOff clears them; nothing is saved.
    #[test]
    fn showdir_arrows_persist_follow_edits_and_turn_off() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let objects = a.scene.doc.objects.clone();
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "ShowDir\n");
        assert!(a.shapec.is_some(), "asks for objects");
        typed(&mut a, "\n");
        assert!(said(&a, "ShowDir: nothing selected"));
        a.scene.selected = vec![0];
        typed(&mut a, "ShowDir\n");
        assert!(
            said(&a, "ShowDir: showing the direction of 1 object"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(a.shapec.is_none(), "the command ended; the display stays");
        assert_eq!(a.showdir.wires.len(), super::super::dir::CURVE_ARROWS);
        assert_eq!(sign(&a, 0), 1.0, "start -> end");
        assert!(!a.hud.marks.preview.is_empty(), "drawn in the viewports");
        assert_eq!(a.scene.doc.objects, objects, "display only");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos
        );
        a.scene.selected = vec![0];
        typed(&mut a, "Flip\n");
        assert_eq!(sign(&a, 0), -1.0, "reversed after Flip");
        a.scene.selected = vec![0];
        typed(&mut a, "Move\n0,0,0\n0,5,0\n");
        assert!(a.showdir.wires.iter().all(|l| (l[0][1] - 5.0).abs() < 1e-9));
        a.scene.selected = vec![0];
        typed(&mut a, "Hide\n");
        assert!(a.showdir.wires.is_empty(), "a hidden object has no arrows");
        typed(&mut a, "Show\n");
        assert!(!a.showdir.wires.is_empty());
        typed(&mut a, "ShowDirOff\n");
        assert!(said(&a, "ShowDirOff: direction display off for 1 object"));
        assert!(a.showdir.wires.is_empty());
        assert!(a.hud.marks.preview.is_empty());
        typed(&mut a, "ShowDirOff\n");
        assert!(said(&a, "ShowDirOff: no direction display is on"));
    }

    /// A preselected exact sphere shows outward normals at once.
    #[cfg(feature = "exact")]
    #[test]
    fn showdir_sphere_normals_point_outward() {
        let mut a = app();
        a.ensure_authority().unwrap();
        super::super::tests::solid(&mut a, r#"{"kind":"sphere","radius":5}"#);
        a.scene.selected = vec![0];
        typed(&mut a, "ShowDir\n");
        assert!(said(&a, "ShowDir: showing the direction of 1 object"));
        assert!(!a.showdir.wires.is_empty());
        for l in &a.showdir.wires {
            // Each arrow's shaft runs from the surface outward.
            let r0 = l[0].iter().map(|v| v * v).sum::<f64>().sqrt();
            let r1 = l[1].iter().map(|v| v * v).sum::<f64>().sqrt();
            assert!((r0 - 5.0).abs() < 1e-6 && r1 > r0, "{l:?}");
        }
    }
}
