// SPDX-License-Identifier: GPL-3.0-or-later
//! Small display and command-line commands the host runs itself:
//!
//! * `ShowOsnap` (#1797) -- show or hide the Osnap panel under the tool grid.
//!   `Show=Yes|No|Toggle` (a bare run toggles; OURS). UI only: the snap settings are
//!   untouched and no Undo step is recorded. Asking for the state it already has
//!   changes nothing and says so.
//! * `NoEcho` (#1798) -- the next command runs with its command-line echo suppressed:
//!   no "> " echo, help line or prompt lines are added to the history until that
//!   command ends (finished or cancelled); the command after it echoes normally.
//!   `NoEcho Line ...` runs the rest of the line as that next command. No Undo step.
//! * `DollyZoom` (#1800) -- `viewcmds::dolly_zoom_command`: the lens changes while the
//!   camera moves so the target plane keeps its size (camera only, no Undo step).
//! * `DimRecenterText` (#1784) -- the selected dimensions' text goes back to its
//!   default position (openNURBS `SetUseDefaultTextPoint`); measurements and every
//!   other property are unchanged. Other objects are skipped and counted. ONE Undo
//!   step when a dimension moved; none when nothing changed.
use super::{App, Changed};
use narwhal_host_document::annotation::AnnotationKind;

/// NoEcho's state: armed for the next command, or that command is running.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum NoEcho {
    #[default]
    Off,
    Armed,
    Starting,
    Running,
}

#[cfg(test)]
pub(super) fn names() -> Vec<&'static str> {
    vec!["ShowOsnap", "NoEcho", "DimRecenterText", "DollyZoom"]
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    pub(super) fn display_cmds_command(&mut self, line: &str) -> Option<Changed> {
        let line = line.trim();
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let word = word.trim_start_matches(['_', '-', '!', '\'']);
        let rest = rest.trim();
        if word.eq_ignore_ascii_case("ShowOsnap") {
            self.hud.cmd.set_last("ShowOsnap");
            let c = self.show_osnap(rest);
            self.sync();
            return Some(c);
        }
        if word.eq_ignore_ascii_case("NoEcho") {
            self.noecho = NoEcho::Armed;
            self.hud.cmd.muted = true;
            if !rest.is_empty() {
                return Some(self.run_name(rest));
            }
            return Some(redraw());
        }
        if word.eq_ignore_ascii_case("DollyZoom") {
            return Some(self.dolly_zoom_command(rest));
        }
        if word.eq_ignore_ascii_case("DimRecenterText") {
            self.hud.cmd.set_last("DimRecenterText");
            let msg = self.dim_recenter_text().unwrap_or_else(|e| e);
            return Some(self.after_layer_edit(Ok(format!("DimRecenterText: {msg}"))));
        }
        None
    }

    fn show_osnap(&mut self, rest: &str) -> Changed {
        let value = rest
            .split_once('=')
            .map_or(rest, |(k, v)| {
                if k.trim().eq_ignore_ascii_case("Show") {
                    v
                } else {
                    "?"
                }
            })
            .trim();
        let want = match value.to_ascii_lowercase().as_str() {
            "" | "toggle" | "t" => !self.osnap_panel_shown(),
            "yes" | "y" => true,
            "no" | "n" => false,
            _ => {
                self.hud.cmd.message(format!(
                    "ShowOsnap: unknown option {} (Show=Yes, No or Toggle)",
                    narwhal_command_core::text::repr(rest)
                ));
                return redraw();
            }
        };
        if want == self.osnap_panel_shown() {
            self.hud.cmd.message(format!(
                "ShowOsnap: the Osnap panel is already {}",
                if want { "shown" } else { "hidden" }
            ));
            return redraw();
        }
        self.osnap_panel_hidden = !want;
        self.hud.cmd.message(if want {
            "Osnap panel shown"
        } else {
            "Osnap panel hidden"
        });
        redraw()
    }

    pub(super) fn osnap_panel_shown(&self) -> bool {
        !self.osnap_panel_hidden
    }

    /// The Osnap panel rows the chrome draws (none while ShowOsnap hid it).
    pub(super) fn osnap_panel_state(&self) -> Vec<(String, bool, usize)> {
        if self.osnap_panel_hidden {
            return Vec::new();
        }
        crate::ui::osnap_panel_rows(&self.osnap)
    }

    /// Before a command starts: an armed NoEcho now belongs to it.
    pub(super) fn noecho_before(&mut self) -> bool {
        let armed = self.noecho == NoEcho::Armed;
        if armed {
            self.noecho = NoEcho::Starting;
        }
        armed
    }

    /// After that command's first run: it is running until it ends.
    pub(super) fn noecho_after(&mut self, armed: bool) {
        if armed && self.noecho == NoEcho::Starting {
            self.noecho = NoEcho::Running;
            self.noecho_settle();
        }
    }

    /// The muted command ended (finished or cancelled): echo again.
    pub(super) fn noecho_settle(&mut self) {
        if self.noecho == NoEcho::Running && !self.hud.cmd.active && self.busy().is_none() {
            self.noecho = NoEcho::Off;
            self.hud.cmd.muted = false;
        }
    }

    fn dim_recenter_text(&mut self) -> Result<String, String> {
        let ids = self.selected_ids();
        if ids.is_empty() {
            return Err("select dimensions".into());
        }
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let mut moved = Vec::new();
        let (mut centred, mut skipped) = (0usize, 0usize);
        for id in ids {
            let dim = matches!(
                a.doc.annotation_info(id).map(|i| i.kind),
                Ok(AnnotationKind::Dimension(_))
            );
            match a.doc.dimension_text_state(id) {
                Ok((true, _)) if dim => centred += 1,
                Ok((false, _)) if dim => moved.push(id),
                _ => skipped += 1,
            }
        }
        let skip = if skipped > 0 {
            format!("; {skipped} object(s) that are not dimensions skipped")
        } else {
            String::new()
        };
        if moved.is_empty() {
            return Err(format!(
                "no dimension text to move ({centred} already at its default position{skip})"
            ));
        }
        let n = moved.len();
        a.step("DimRecenterText", |tx| {
            for id in &moved {
                tx.recenter_dimension_text(*id)?;
            }
            Ok(())
        })?;
        Ok(format!(
            "{n} dimension text(s) moved to the default position{}{skip}",
            if centred > 0 {
                format!(", {centred} already there")
            } else {
                String::new()
            }
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::*;
    use narwhal_host_document::Id;

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn newest(a: &App) -> Id {
        *a.history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object_ids()
            .last()
            .unwrap()
    }

    #[test]
    fn every_command_is_host_run_with_help_and_not_refused() {
        for n in names() {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            assert!(
                crate::app::HOST_DISPATCH_KEYS.contains(&n.to_lowercase().as_str()),
                "{n}"
            );
            assert!(crate::help_lines::help_line(n).is_some(), "{n}");
            assert!(crate::commands::refusal(&n.to_lowercase()).is_none(), "{n}");
        }
    }

    fn screen_width(a: &App, k: usize) -> f64 {
        let cam = &a.scene.views[k].camera;
        let [right, _, _] = cam.view_axes();
        let t = cam.target;
        let p = |s: f64| {
            [
                t[0] + s * right[0],
                t[1] + s * right[1],
                t[2] + s * right[2],
            ]
        };
        let (x0, _) = crate::snap::project(cam, p(-5.0)).unwrap();
        let (x1, _) = crate::snap::project(cam, p(5.0)).unwrap();
        x1 - x0
    }

    /// DollyZoom Lens=2x keeps a 10-unit box side at the target the same screen width
    /// (within one pixel) while the eye moves back; a drag does the same; Esc restores;
    /// a parallel viewport is refused; nothing records an Undo step.
    #[test]
    fn dolly_zoom_keeps_the_target_size() {
        let mut a = app();
        a.sync();
        let k = a
            .scene
            .views
            .iter()
            .position(|v| !v.camera.parallel)
            .unwrap();
        a.scene.active = k;
        let n = undos(&a);
        let (w0, d0, l0) = (
            screen_width(&a, k),
            a.scene.views[k].camera.distance,
            a.scene.views[k].camera.lens,
        );
        typed(&mut a, &format!("DollyZoom Lens={}\n", 2.0 * l0));
        let cam = a.scene.views[k].camera;
        assert_eq!(cam.lens, 2.0 * l0, "{}", last(&a));
        assert!((cam.distance - 2.0 * d0).abs() < 1e-9, "the eye moved back");
        assert!(
            (screen_width(&a, k) - w0).abs() < 1.0,
            "{} vs {w0}",
            screen_width(&a, k)
        );
        // A drag: the session changes lens and distance together; Esc restores.
        let start = a.scene.views[k].camera;
        typed(&mut a, "DollyZoom\n");
        let (cx, cy) = (cam.x0 + cam.width / 2.0, cam.y0 + cam.height / 2.0);
        a.zoom_dynamic_press(cx, cy).unwrap();
        a.zoom_dynamic_drag(cy - 60.0).unwrap();
        let moved = a.scene.views[k].camera;
        assert!(moved.lens != start.lens, "the drag changed the lens");
        assert!((moved.distance / moved.lens - start.distance / start.lens).abs() < 1e-9);
        assert!((screen_width(&a, k) - w0).abs() < 1.0);
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert_eq!(a.scene.views[k].camera, start, "Esc restores");
        assert_eq!(last(&a), "DollyZoom cancelled");
        // A parallel viewport is refused.
        let p = a
            .scene
            .views
            .iter()
            .position(|v| v.camera.parallel)
            .unwrap();
        a.scene.active = p;
        let before = a.scene.views[p].camera;
        typed(&mut a, "DollyZoom Lens=100\n");
        assert!(
            last(&a).contains("needs a perspective viewport"),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.views[p].camera, before);
        assert_eq!(undos(&a), n, "camera only: no Undo step");
    }

    /// ShowOsnap No hides the panel and Yes brings it back; asking for the state it
    /// has changes nothing; the snap settings and the Undo history are untouched.
    #[test]
    fn show_osnap_hides_and_shows_the_panel() {
        let mut a = app();
        a.sync();
        assert!(!a.hud.chrome_state.osnap.is_empty(), "shown at start");
        let snaps = a.osnap.clone();
        let n = undos(&a);
        typed(&mut a, "ShowOsnap Show=No\n");
        assert!(a.hud.chrome_state.osnap.is_empty(), "{}", last(&a));
        assert_eq!(last(&a), "Osnap panel hidden");
        typed(&mut a, "ShowOsnap Show=Yes\n");
        assert!(!a.hud.chrome_state.osnap.is_empty(), "{}", last(&a));
        typed(&mut a, "ShowOsnap Show=Yes\n");
        assert_eq!(last(&a), "ShowOsnap: the Osnap panel is already shown");
        assert!(!a.hud.chrome_state.osnap.is_empty());
        typed(&mut a, "ShowOsnap\n");
        assert!(a.hud.chrome_state.osnap.is_empty(), "a bare run toggles");
        typed(&mut a, "ShowOsnap Show=Toggle\n");
        assert!(!a.hud.chrome_state.osnap.is_empty());
        assert_eq!(a.osnap, snaps, "snap settings unchanged");
        assert_eq!(undos(&a), n, "UI only: no Undo step");
    }

    /// A macro starting with NoEcho adds no lines to the history; the command after it
    /// echoes normally. The muted command still runs (its object is added).
    #[test]
    fn no_echo_mutes_the_next_command_only() {
        let mut a = app();
        let objects = a.scene.doc.objects.len();
        let before = a.hud.cmd.transcript().len();
        typed(&mut a, "NoEcho\n");
        let armed = a.hud.cmd.transcript().len();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        assert_eq!(a.scene.doc.objects.len(), objects + 1, "Line ran");
        assert_eq!(
            a.hud.cmd.transcript().len(),
            armed,
            "no prompt lines: {:?}",
            &a.hud.cmd.transcript()[before..]
        );
        typed(&mut a, "Line\n0,1,0\n4,1,0\n");
        assert_eq!(a.scene.doc.objects.len(), objects + 2);
        assert!(
            a.hud.cmd.transcript()[armed..]
                .iter()
                .any(|l| l == "> Line"),
            "the next command echoes: {:?}",
            &a.hud.cmd.transcript()[armed..]
        );
        // On one line: NoEcho then the command.
        let at = a.hud.cmd.transcript().len();
        typed(&mut a, "NoEcho Line\n0,2,0\n4,2,0\n");
        assert_eq!(a.scene.doc.objects.len(), objects + 3);
        assert_eq!(
            a.hud.cmd.transcript().len(),
            at + 2,
            "only the typed line and NoEcho's help line"
        );
        assert!(!a.hud.cmd.muted);
    }

    /// A cancelled muted command echoes again afterwards.
    #[test]
    fn no_echo_ends_with_a_cancelled_command() {
        let mut a = app();
        typed(&mut a, "NoEcho\nLine\n");
        assert!(a.hud.cmd.muted);
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert!(!a.hud.cmd.muted, "Esc ended the muted command");
        let at = a.hud.cmd.transcript().len();
        typed(&mut a, "Line\n");
        assert!(a.hud.cmd.transcript().len() > at);
    }

    /// A dimension whose text was dragged returns to its default position as ONE Undo
    /// step; its measurement is unchanged; a curve in the selection is skipped and
    /// reported; a second run changes nothing and records nothing.
    #[test]
    fn dim_recenter_text_moves_dragged_text_back() {
        let mut a = app();
        typed(&mut a, "DimAligned\n0,0,0\n10,0,0\n5,3,0\n");
        let id = newest(&a);
        fn doc(a: &App) -> &narwhal_host_document::Document {
            &a.history.authority.as_ref().unwrap().doc
        }
        let (default, home) = doc(&a).dimension_text_state(id).unwrap();
        assert!(default, "a new dimension's text is at its default point");
        let measure = doc(&a).annotation_info(id).unwrap().measurement;
        a.history
            .authority
            .as_mut()
            .unwrap()
            .step("drag", |tx| tx.set_dimension_text_point(id, [8.0, 6.0]))
            .unwrap();
        let (default, dragged) = doc(&a).dimension_text_state(id).unwrap();
        assert!(!default);
        assert_ne!(dragged, home, "the text moved");
        typed(&mut a, "Line\n0,-5,0\n3,-5,0\nSelAll\n");
        let n = undos(&a);
        typed(&mut a, "DimRecenterText\n");
        let msg = last(&a);
        assert!(
            msg.contains("1 dimension text(s) moved"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(
            msg.contains("1 object(s) that are not dimensions skipped"),
            "{msg}"
        );
        let (default, now) = doc(&a).dimension_text_state(id).unwrap();
        assert!(default, "{msg}");
        assert!(
            (now[0] - home[0]).abs() < 1e-9 && (now[1] - home[1]).abs() < 1e-9,
            "{now:?} vs {home:?}"
        );
        assert_eq!(doc(&a).annotation_info(id).unwrap().measurement, measure);
        assert_eq!(undos(&a), n + 1, "one Undo step");
        typed(&mut a, "DimRecenterText\n");
        assert!(
            last(&a).contains("no dimension text to move"),
            "{:?} {:?} {:?}",
            a.hud.cmd.transcript(),
            a.scene.selected,
            a.hud.prompt
        );
        assert_eq!(undos(&a), n + 1, "nothing changed: no step");
    }
}
