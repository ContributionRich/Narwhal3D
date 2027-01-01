// SPDX-License-Identifier: GPL-3.0-or-later
//! Fullscreen (#1865): the viewports fill the screen.
//!
//! MEASURED (help): the command fills the monitor with the viewports, hiding the menus,
//! status bar, toolbars, command prompt and window title bar; Esc returns. The hidden
//! one-line options (typed after `-Fullscreen`) are ShowLayer, ShowCommand, ShowStatus,
//! ShowProperties, ShowMenu, ShowTitle, ShowFloating and DisableEscape.
//!
//! Here the window goes borderless fullscreen and the application chrome (menu bar,
//! toolbars, side panels) is put away until Esc (or Fullscreen again) puts it back
//! exactly as it was. No Undo step: the document is untouched.
//!
//! OURS (flagged): every Show option defaults to No; `ShowCommand=Yes ShowStatus=Yes`
//! together keep the plain command line and status band; either alone, and
//! ShowLayer / ShowProperties / ShowMenu / ShowTitle / ShowFloating = Yes, are refused
//! by name as not implemented yet (nothing changes). With DisableEscape=Yes only
//! running Fullscreen again returns. Esc returns only while no command is running (a
//! running command's Esc cancels it first).
use super::{App, Changed};
use narwhal_host_chrome::Chrome;

pub(super) const NAME: &str = "Fullscreen";

/// The state put away while fullscreen: restored exactly on return.
pub(crate) struct Full {
    chrome: Option<Box<Chrome>>,
    disable_escape: bool,
}

/// The options typed on one line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Options {
    command: bool,
    status: bool,
    disable_escape: bool,
}

fn yes_no(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "yes" | "y" | "true" | "on" => Some(true),
        "no" | "n" | "false" | "off" => Some(false),
        _ => None,
    }
}

fn parse(rest: &str) -> Result<Options, String> {
    let mut o = Options::default();
    for tok in rest.split_whitespace() {
        let (k, v) = tok
            .split_once('=')
            .ok_or_else(|| format!("unknown option {tok}"))?;
        let on = yes_no(v.trim()).ok_or_else(|| format!("{k} must be Yes or No"))?;
        match k.trim().to_ascii_lowercase().as_str() {
            "showcommand" => o.command = on,
            "showstatus" | "showstatusbar" => o.status = on,
            "disableescape" => o.disable_escape = on,
            "showlayer" | "showproperties" | "showmenu" | "showtitle" | "showfloating"
            | "showtoolbars" => {
                if on {
                    return Err(format!("{}=Yes is not implemented yet", k.trim()));
                }
            }
            _ => return Err(format!("unknown option {}", k.trim())),
        }
    }
    if o.command != o.status {
        return Err(
            "showing only one of the command line and the status bar is not implemented yet".into(),
        );
    }
    Ok(o)
}

impl App {
    /// True while Fullscreen is on.
    pub fn fullscreen_on(&self) -> bool {
        self.fullscreen.is_some()
    }

    /// `Fullscreen [options]`: on, or (already on) back to the previous layout.
    pub(super) fn fullscreen_command(&mut self, line: &str) -> Option<Changed> {
        let (word, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        if !word
            .trim_start_matches(['_', '-', '!', '\''])
            .eq_ignore_ascii_case(NAME)
        {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        if self.fullscreen.is_some() {
            return Some(self.fullscreen_leave());
        }
        let o = match parse(rest) {
            Ok(o) => o,
            Err(e) => {
                self.hud.cmd.message(format!("{NAME}: {e}"));
                self.sync();
                return Some(Changed {
                    redraw: true,
                    ..Default::default()
                });
            }
        };
        self.fullscreen = Some(Full {
            chrome: self.hud.chrome.take(),
            disable_escape: o.disable_escape,
        });
        self.hud.fullscreen_band = Some(o.command);
        self.window_fullscreen = Some(true);
        let back = if o.disable_escape {
            "run Fullscreen again to return"
        } else {
            "Esc returns"
        };
        self.hud.cmd.message(format!("{NAME}: on ({back})"));
        Some(self.fullscreen_relayout())
    }

    /// Esc while fullscreen and no command runs: back to the previous layout.
    pub(super) fn fullscreen_escape(&mut self) -> Option<Changed> {
        let f = self.fullscreen.as_ref()?;
        if f.disable_escape || self.prompt_owned() || self.hud.cmd.active {
            return None;
        }
        Some(self.fullscreen_leave())
    }

    fn fullscreen_leave(&mut self) -> Changed {
        let Some(f) = self.fullscreen.take() else {
            return Changed::default();
        };
        self.hud.chrome = f.chrome;
        self.hud.fullscreen_band = None;
        self.window_fullscreen = Some(false);
        self.hud.cmd.message(format!("{NAME}: off"));
        self.fullscreen_relayout()
    }

    fn fullscreen_relayout(&mut self) -> Changed {
        let (w, h) = (self.width, self.height);
        if w > 0 && h > 0 {
            self.resize(w, h);
        } else {
            self.sync();
        }
        Changed {
            redraw: true,
            geometry: false,
            upload: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::*;
    use narwhal_ui_core::routing::Key;

    fn chromed() -> App {
        let mut a = app();
        a.enable_chrome().unwrap();
        a.resize(1200, 800);
        a
    }

    /// Fullscreen puts the chrome away, gives the viewports the whole window and asks
    /// for a fullscreen window; Esc restores the previous layout exactly.
    #[test]
    fn fullscreen_hides_everything_and_esc_restores_it() {
        let mut a = chromed();
        let before = a.hud.bands(1200, 800);
        let area = a.scene.area;
        typed(&mut a, "Fullscreen\n");
        assert!(a.fullscreen_on());
        assert!(
            a.hud.chrome.is_none(),
            "menus, toolbars and panels are hidden"
        );
        assert_eq!(a.window_fullscreen, Some(true));
        let b = a.hud.bands(1200, 800);
        assert_eq!(
            b.viewport,
            [0.0, 0.0, 1200.0, 800.0],
            "the viewports fill it"
        );
        assert_eq!(b.status_h, 0.0, "no status bar");
        assert!(b.console[3] <= 0.0, "no command line: {:?}", b.console);
        assert_eq!(a.hud.status_pane_at(600.0, 799.0, 1200, 800), None);
        a.window_fullscreen = None;
        a.key(Key::Esc, 0, "");
        assert!(!a.fullscreen_on());
        assert!(a.hud.chrome.is_some());
        assert_eq!(a.window_fullscreen, Some(false));
        assert_eq!(
            a.hud.bands(1200, 800),
            before,
            "the layout comes back exactly"
        );
        assert_eq!(a.scene.area, area);
        assert_eq!(last(&a), "Fullscreen: off");
    }

    /// Options on one line: ShowCommand and ShowStatus keep the band; a part that
    /// cannot be shown yet is refused by name and nothing changes; DisableEscape makes
    /// Esc do nothing (Fullscreen again returns).
    #[test]
    fn fullscreen_options_on_one_line() {
        let mut a = chromed();
        typed(&mut a, "-Fullscreen ShowCommand=Yes ShowStatus=Yes\n");
        assert!(a.fullscreen_on());
        let b = a.hud.bands(1200, 800);
        assert!(b.status_h > 0.0 && b.console[3] > b.console[1], "{b:?}");
        assert!(b.viewport[3] < 800.0);
        a.key(Key::Esc, 0, "");
        assert!(!a.fullscreen_on());

        typed(&mut a, "-Fullscreen ShowMenu=Yes\n");
        assert!(!a.fullscreen_on());
        assert!(
            last(&a).contains("ShowMenu=Yes is not implemented yet"),
            "{}",
            last(&a)
        );
        typed(&mut a, "-Fullscreen ShowCommand=Yes\n");
        assert!(!a.fullscreen_on());
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));

        typed(&mut a, "-Fullscreen DisableEscape=Yes\n");
        assert!(a.fullscreen_on());
        a.key(Key::Esc, 0, "");
        assert!(a.fullscreen_on(), "Esc is disabled");
        typed(&mut a, "Fullscreen\n");
        assert!(!a.fullscreen_on());
        assert!(a.hud.chrome.is_some());
    }
}
