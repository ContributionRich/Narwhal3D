// SPDX-License-Identifier: GPL-3.0-or-later
//! The prompt of a private input session (no command_core command running): the
//! SelWindow/SelCrossing corners, the Gumball's typed value and drag strength. Today's
//! app makes each of these the active command (`GumballNumericCmd`, ...), so its
//! command line shows their prompt rather than "Command:".

use super::App;

impl App {
    pub(super) fn session_prompt(&self) -> Option<String> {
        if let Some(p) = self.pick_for_prompt() {
            return Some(p);
        }
        if let Some(p) = self.curve_tool_prompt() {
            return Some(p);
        }
        if let Some(p) = self.exc_prompt() {
            return Some(p);
        }
        if let Some(p) = self.tangent_prompt() {
            return Some(p);
        }
        if let Some(p) = self.line_mode_prompt() {
            return Some(p);
        }
        if let Some(p) = self.nzc_prompt() {
            return Some(p);
        }
        if let Some((_, first)) = self.sel_rect_cmd {
            return Some(match first {
                None => "First corner of the selection rectangle:".into(),
                Some(_) => "Opposite corner:".into(),
            });
        }
        if let Some((mode, axis, _)) = &self.gum_typed {
            let name = gumball_mode_name(*mode);
            return Some(
                narwhal_ui_core::gumball_policy::numeric_prompt(name, Some(*axis as i64))
                    .unwrap_or_else(|| "Value:".into()),
            );
        }
        if self.gum_menu.strength_prompt {
            return Some(format!(
                "Drag strength percent <{}>:",
                self.gum_menu.strength
            ));
        }
        if self.hud.cmd.active {
            if let Some(p) = &self.ask_prompt {
                return Some(p.clone());
            }
        }
        None
    }

    /// A clicked prompt option while a host session owns the prompt: the same as
    /// typing its name and pressing Enter.
    pub(super) fn session_option_clicked(&mut self, tok: &str) -> super::Changed {
        self.hud.cmd.clear();
        self.type_text(&format!("{tok}\n"))
    }

    /// Shows a host session's step prompt: in the prompt bar (options clickable) and
    /// in the command history.
    pub(super) fn post_ask(&mut self, text: String) {
        self.ask_prompt = Some(text.clone());
        self.sync();
        self.hud.cmd.message(text);
    }
}

/// Today's gumball.py mode name (MOVE = "move", ...), the key of its ui_core
/// gumball_policy prompts and messages.
pub(super) fn gumball_mode_name(mode: narwhal_host_gumball::Mode) -> &'static str {
    use narwhal_host_gumball::Mode as M;
    match mode {
        M::Move => "move",
        M::Rotate => "rotate",
        M::Scale => "scale",
        M::Origin => "origin",
        M::Plane => "plane",
        M::Scale2D => "scale2d",
        M::Scale3D => "scale3d",
        M::Menu => "menu",
        M::Extrude => "extrude",
        M::ExtrudeAxis => "extrude_axis",
        M::ExtrudePlane => "extrude_plane",
        M::ExtrudeScale => "extrude_scale",
        M::ExtrudeOpen => "extrude_open",
        M::ExtrudeBoth => "extrude_both",
        M::Cut => "cut",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use narwhal_ui_core::routing::Key;

    /// SelWindow's corners show as the prompt; Esc restores "Command:" and the next
    /// command runs.
    #[test]
    fn selwindow_prompt_then_esc_restores_command() {
        let mut a = four_views();
        typed(&mut a, "SelWindow\n");
        assert_eq!(a.prompt(), "First corner of the selection rectangle:");
        assert_eq!(
            a.hud.prompt.as_deref(),
            Some("First corner of the selection rectangle:")
        );
        typed(&mut a, "0,0,0\n");
        assert_eq!(a.prompt(), "Opposite corner:");
        a.key(Key::Esc, 0, "");
        assert_eq!(a.prompt(), "Command:");
        assert_eq!(a.hud.prompt, None);
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// A click on a Gumball move arrow shows the typed-distance prompt.
    #[test]
    fn gumball_numeric_prompt_is_shown() {
        let mut a = four_views();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected = vec![0];
        a.gum_typed = Some((
            narwhal_host_gumball::Mode::Move,
            0,
            narwhal_host_gumball::Frame {
                origin: [0.0; 3],
                axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            },
        ));
        a.sync();
        assert_eq!(a.prompt(), "Distance (x):");
        assert_eq!(a.hud.prompt.as_deref(), Some("Distance (x):"));
        a.key(Key::Esc, 0, "");
        assert_eq!(a.prompt(), "Command:");
    }
}
