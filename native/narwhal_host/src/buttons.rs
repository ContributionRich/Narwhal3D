// SPDX-License-Identifier: GPL-3.0-or-later
//! Right- and middle-button gestures in a viewport: a drag navigates, a stationary click
//! is a command (pure state; the window feeds it pointer events and acts on what it says).
//!
//! MEASURED (help: options/mouse): a right-button click-and-hold of the context-menu delay
//! opens the context menu; a right click repeats the last command / acts as Enter;
//! the middle button's view modes navigate (Pan: Ctrl zooms, Alt/Shift rotate). The rules
//! (thresholds, delay, the middle-button table) are ui_core `navigation`'s:
//! `RMB_DRAG_THRESHOLD_PX` (OURS), `DEFAULT_CONTEXT_MENU_DELAY_MS` (MEASURED 250 ms),
//! `rmb_move_step` / `rmb_release_action` / `mmb_action`.
use narwhal_ui_core::navigation::{self as nav, NavAction, RmbOutcome};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug)]
struct Press {
    at: (f64, f64),
    /// Where navigation last accounted for (deltas are measured from here).
    last: (f64, f64),
    moved: f64,
    dragging: bool,
    since_ms: f64,
}

/// What a button release turned out to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    /// Nothing: no press was tracked (e.g. it began outside the viewport or focus was lost).
    None,
    /// The press was a navigation drag; it ends.
    Drag,
    /// A stationary right click: Enter (or repeat the last command when idle).
    Enter,
    /// A stationary right click held for the context-menu delay.
    ContextMenu,
    /// A stationary middle click.
    MiddleClick,
}

/// The two navigation buttons' presses.
#[derive(Clone, Debug, Default)]
pub struct Buttons {
    right: Option<Press>,
    middle: Option<Press>,
}

impl Buttons {
    fn slot(&mut self, b: Button) -> &mut Option<Press> {
        match b {
            Button::Right => &mut self.right,
            Button::Middle => &mut self.middle,
        }
    }

    /// A press at `(x, y)`, `now_ms` on any monotonic clock.
    pub fn press(&mut self, b: Button, x: f64, y: f64, now_ms: f64) {
        *self.slot(b) = Some(Press {
            at: (x, y),
            last: (x, y),
            moved: 0.0,
            dragging: false,
            since_ms: now_ms,
        });
    }

    pub fn held(&self, b: Button) -> bool {
        match b {
            Button::Right => self.right.is_some(),
            Button::Middle => self.middle.is_some(),
        }
    }

    /// The pointer moved: for each held button past the drag threshold, the navigation
    /// delta since it last navigated. Below the threshold nothing navigates (a click must
    /// not nudge the view); crossing it delivers the whole travel at once.
    pub fn motion(&mut self, x: f64, y: f64) -> Vec<(Button, f64, f64)> {
        let mut out = Vec::new();
        for b in [Button::Right, Button::Middle] {
            let Some(p) = self.slot(b).as_mut() else {
                continue;
            };
            let Some((moved, outcome)) =
                nav::rmb_move_step(p.at.0, p.at.1, x, y, p.moved, nav::RMB_DRAG_THRESHOLD_PX)
            else {
                continue;
            };
            p.moved = moved;
            if outcome == RmbOutcome::Drag {
                p.dragging = true;
            }
            if p.dragging {
                out.push((b, x - p.last.0, y - p.last.1));
                p.last = (x, y);
            }
        }
        out
    }

    /// The button went up.
    pub fn release(&mut self, b: Button, now_ms: f64) -> Release {
        let Some(p) = self.slot(b).take() else {
            return Release::None;
        };
        if p.dragging {
            return Release::Drag;
        }
        match b {
            Button::Middle => Release::MiddleClick,
            Button::Right => match nav::rmb_release_action(
                now_ms - p.since_ms,
                p.moved,
                nav::DEFAULT_CONTEXT_MENU_DELAY_MS_F64,
                nav::RMB_DRAG_THRESHOLD_PX,
            ) {
                RmbOutcome::Menu => Release::ContextMenu,
                RmbOutcome::Drag => Release::Drag,
                _ => Release::Enter,
            },
        }
    }

    /// The window lost focus: the releases will never arrive; forget every press.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// The middle button's navigation for the modifiers (ui_core MOD_* bits), in the
/// project's default middle-button mode (ui_core: Pan; OURS until the reference default is
/// decoded, docs/SOURCE_DATA.md).
pub fn middle_action(mods: u32) -> crate::camera::Nav {
    use crate::camera::Nav;
    match nav::mmb_action(Some(nav::MmbMode::Pan), mods) {
        NavAction::Rotate => Nav::Rotate,
        NavAction::Pan => Nav::Pan,
        NavAction::Zoom => Nav::Zoom,
        NavAction::Dolly => Nav::Dolly,
        _ => Nav::Other,
    }
}

/// Folds winit's X11 wheel "click" pairs into one notch. winit 0.30 reports a
/// MouseWheel for BOTH the press and the release of X buttons 4-7 (event_processor
/// `xinput2_button_input` ignores the state), so a clicky wheel without XI2 smooth
/// scrolling -- and every XTest wheel -- zoomed two steps per notch, twice today's
/// (MEASURED QA run6 views/viewport_menus 03-04: Blender takes one per notch). The
/// release arrives back to back with its press; OURS: a whole-line delta of the same
/// sign within [`WHEEL_PAIR_MS`] of the previous one is that release.
#[derive(Clone, Copy, Debug, Default)]
pub struct WheelPairs {
    /// The last kept whole-line delta and when it came (ms), awaiting its release.
    open: Option<(f64, f64)>,
}

/// OURS: the longest gap between an X wheel button's press and release events.
pub const WHEEL_PAIR_MS: f64 = 4.0;

impl WheelPairs {
    /// The notches to act on for a wheel event of `notches` at `now` (ms); whole-line
    /// only when `line` (a LineDelta).
    pub fn notches(&mut self, notches: f64, line: bool, now: f64) -> f64 {
        let whole = line && notches.abs() == 1.0;
        if !whole {
            self.open = None;
            return notches;
        }
        if let Some((prev, at)) = self.open.take() {
            if prev == notches && now - at <= WHEEL_PAIR_MS {
                return 0.0;
            }
        }
        self.open = Some((notches, now));
        notches
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stationary_right_click_is_enter_and_a_drag_navigates() {
        let mut b = Buttons::default();
        b.press(Button::Right, 100.0, 100.0, 0.0);
        // Jitter within the threshold does not navigate.
        assert!(b.motion(102.0, 101.0).is_empty());
        assert_eq!(b.release(Button::Right, 80.0), Release::Enter);
        // Held for the context-menu delay: the context menu.
        b.press(Button::Right, 100.0, 100.0, 0.0);
        assert_eq!(b.release(Button::Right, 300.0), Release::ContextMenu);
        // Past the threshold: the whole travel, then increments.
        b.press(Button::Right, 100.0, 100.0, 0.0);
        assert_eq!(b.motion(106.0, 100.0), vec![(Button::Right, 6.0, 0.0)]);
        assert_eq!(b.motion(104.0, 100.0), vec![(Button::Right, -2.0, 0.0)]);
        // Back within the radius: still a drag, never a click.
        assert_eq!(b.release(Button::Right, 50.0), Release::Drag);
        assert_eq!(b.release(Button::Right, 60.0), Release::None);
    }

    #[test]
    fn middle_button_and_focus_loss() {
        let mut b = Buttons::default();
        b.press(Button::Middle, 0.0, 0.0, 0.0);
        assert_eq!(b.release(Button::Middle, 900.0), Release::MiddleClick);
        b.press(Button::Middle, 0.0, 0.0, 0.0);
        b.press(Button::Right, 0.0, 0.0, 0.0);
        assert_eq!(b.motion(0.0, 10.0).len(), 2);
        b.clear();
        assert!(!b.held(Button::Middle) && !b.held(Button::Right));
        assert!(b.motion(0.0, 20.0).is_empty());
        assert_eq!(b.release(Button::Right, 1.0), Release::None);
        use crate::camera::Nav;
        use narwhal_ui_core::navigation::{MOD_ALT, MOD_CTRL};
        assert_eq!(middle_action(0), Nav::Pan);
        assert_eq!(middle_action(MOD_CTRL), Nav::Zoom);
        assert_eq!(middle_action(MOD_ALT), Nav::Rotate);
    }

    #[test]
    fn an_x_wheel_press_and_release_are_one_notch() {
        let mut w = WheelPairs::default();
        // Five notches, each a press/release pair 0.1 ms apart, 30 ms between notches.
        let mut total = 0.0;
        for k in 0..5 {
            let t = k as f64 * 30.0;
            total += w.notches(1.0, true, t);
            total += w.notches(1.0, true, t + 0.1);
        }
        assert_eq!(total, 5.0);
        // Opposite directions back to back are both kept; smooth deltas pass through.
        assert_eq!(w.notches(-1.0, true, 200.0), -1.0);
        assert_eq!(w.notches(1.0, true, 200.1), 1.0);
        assert_eq!(w.notches(0.5, false, 200.2), 0.5);
        // A fast spin's notches 8 ms apart all count.
        let mut w = WheelPairs::default();
        let spun: f64 = (0..4).map(|k| w.notches(1.0, true, k as f64 * 8.0)).sum();
        assert_eq!(spun, 4.0);
    }
}
