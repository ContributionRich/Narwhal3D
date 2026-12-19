// SPDX-License-Identifier: GPL-3.0-or-later
//! The Display panel: "Apply to" (Active / All), the display-mode buttons and one row
//! per viewport, laid out by ui_core `ui_right_dock::display_layout` with the metrics
//! the Blender host used (MEASURED `rightpanel.DISPLAY_*`). Clicking a control returns
//! an [`Action`]; the host changes its panes and reports the result back through
//! [`DisplayPanel`].

use crate::{rgba, Action, Chrome, ChromeState, Rect, Target};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::ui_right_dock::{display_layout, DisplayMetrics};

pub const PAD: f64 = 11.0; // MEASURED rightpanel.DISPLAY_PAD
pub const LABEL_H: f64 = 28.0; // MEASURED rightpanel.DISPLAY_LABEL_H
pub const ROW_H: f64 = 30.0; // MEASURED rightpanel.DISPLAY_ROW_H
pub const GAP: f64 = 6.0; // MEASURED rightpanel.DISPLAY_GAP

/// What the Display panel shows, owned by the host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DisplayPanel {
    /// "Apply to": false = the active viewport, true = every viewport.
    pub all: bool,
    /// The display modes the host implements, in button order.
    pub modes: Vec<String>,
    /// `(viewport name, its display mode)` in pane order.
    pub viewports: Vec<(String, String)>,
    /// Index of the active viewport.
    pub active: usize,
}

impl DisplayPanel {
    /// The mode the buttons mark: the active viewport's, or with "All" the one mode
    /// every viewport shares (None when they differ).
    pub fn current_mode(&self) -> Option<&str> {
        if self.all {
            let first = self.viewports.first()?.1.as_str();
            self.viewports
                .iter()
                .all(|(_, m)| m == first)
                .then_some(first)
        } else {
            self.viewports.get(self.active).map(|(_, m)| m.as_str())
        }
    }
}

impl Chrome {
    pub(crate) fn draw_display(
        &self,
        l: &mut DrawList,
        body: Rect,
        state: &ChromeState,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let d = &state.display;
        let lay = display_layout(
            body,
            d.viewports.len(),
            d.modes.len(),
            &DisplayMetrics {
                pad: PAD * s,
                label_h: LABEL_H * s,
                row_h: ROW_H * s,
                gap: GAP * s,
            },
        );
        let font = 11.0 * s;
        for (b, name) in lay
            .labels
            .iter()
            .zip(["Apply to", "Display mode", "Viewports"])
        {
            l.text(
                b[0],
                (b[1] + b[3]) / 2.0 - font * 0.35,
                font,
                0,
                rgba(t, "TEXT_MUTED"),
                name.as_bytes(),
            )?;
        }
        let current = d.current_mode();
        let mut button = |l: &mut DrawList, b: Rect, on: bool, text: &str, target: Target| {
            let hover = self.hover.as_ref() == Some(&target);
            l.rect(b, rgba(t, if on { "ACCENT" } else { "BORDER" }))?;
            l.rect(
                [b[0] + 1.0, b[1] + 1.0, b[2] - 1.0, b[3] - 1.0],
                rgba(
                    t,
                    if on {
                        "ACCENT_SOFT"
                    } else if hover {
                        "TOOL_HOVER"
                    } else {
                        "LIST_BG"
                    },
                ),
            )?;
            l.clip_push(
                b[0] as i32,
                b[1] as i32,
                (b[2] - b[0]).max(0.0) as i32,
                (b[3] - b[1]).max(0.0) as i32,
            )?;
            l.text(
                b[0] + 7.0 * s,
                (b[1] + b[3]) / 2.0 - font * 0.35,
                font,
                0,
                rgba(t, if on { "RAIL_ACTIVE_TEXT" } else { "TEXT" }),
                text.as_bytes(),
            )?;
            l.clip_pop()?;
            hits.push((b, target));
            Ok::<(), DrawListError>(())
        };
        for (k, b) in lay.scope.iter().enumerate() {
            let all = k == 1;
            let text = if all { "All" } else { "Active" };
            button(l, *b, d.all == all, text, Target::DisplayScope(all))?;
        }
        for (k, b) in lay.modes.iter().enumerate() {
            let name = &d.modes[k];
            let on = current == Some(name.as_str());
            button(l, *b, on, name, Target::DisplayMode(name.clone()))?;
        }
        for (k, b) in lay.viewports.iter().enumerate() {
            let (name, mode) = &d.viewports[k];
            let text = format!("{name} \u{2014} {mode}");
            button(l, *b, k == d.active, &text, Target::DisplayViewport(k))?;
        }
        Ok(())
    }

    pub(crate) fn display_click(target: Target) -> Vec<Action> {
        match target {
            Target::DisplayScope(all) => vec![Action::SetDisplayScope(all), Action::Redraw],
            Target::DisplayMode(m) => vec![Action::SetDisplayMode(m), Action::Redraw],
            Target::DisplayViewport(k) => vec![Action::ActivateViewport(k), Action::Redraw],
            _ => vec![Action::Consumed],
        }
    }
}
