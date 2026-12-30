// SPDX-License-Identifier: GPL-3.0-or-later
//! Repeat (#1611), SystemInfo (#1612) and About (#1613), NEW in the native host:
//!
//! * Repeat asks "Command to repeat:" (or takes the name on its line, or `*Name`) and
//!   starts that command again each time it finishes, until Esc (DERIVED from the help
//!   page: "up to 10000 times or until it is canceled"). The event loop restarts it
//!   ([`App::repeat_poll`]); each run is that command's own Undo step. OURS: an unknown
//!   name is refused by name, and a command that finishes without asking for anything
//!   runs once and repeating stops with a message -- never a silent 10000-run loop.
//! * SystemInfo prints the build, platform, processor threads, graphics adapter and
//!   window in the command history; About prints the name, version, license and source.
//!   OURS: their windows are not implemented yet and they say so. Neither changes the
//!   document nor makes an Undo step.

use super::{App, Changed, HOST_DISPATCH_KEYS, HOST_RUN_COMMANDS};

/// DERIVED (help page): the most runs Repeat makes.
pub(super) const MAX_REPEATS: u32 = 10_000;

/// The command Repeat restarts and how many times it has started it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Repeating {
    pub name: String,
    pub runs: u32,
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

/// The application version this build reports (the release sets NARWHAL3D_VERSION).
fn version() -> String {
    std::env::var("NARWHAL3D_VERSION")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

impl App {
    /// Repeat, `*Name`, SystemInfo and About typed (None: not one of these).
    pub(super) fn repeat_info_command(&mut self, line: &str) -> Option<Changed> {
        let t = line.trim();
        // `*Name` (help page: "Type a command name with an asterisk (*) before the
        // name"), also behind macro prefixes (`_*Circle`, `! *Circle`). OURS: a bare
        // `*` asks which command, as Repeat does.
        let lead = t.trim_start_matches(['_', '-', '!', '\'', ' ', '\t']);
        if let Some(name) = lead.strip_prefix('*') {
            self.hud.cmd.set_last(t);
            let name = name.trim();
            if name.is_empty() {
                self.repeat_ask = true;
                self.post_ask("Command to repeat:".into());
                return Some(redraw());
            }
            return Some(self.repeat_start(name));
        }
        let (word, rest) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
        let word = word.trim_start_matches(['_', '-', '!', '\'']);
        if word.eq_ignore_ascii_case("Repeat") {
            self.hud.cmd.set_last("Repeat");
            let rest = rest.trim();
            if rest.is_empty() {
                self.repeat_ask = true;
                self.post_ask("Command to repeat:".into());
                return Some(redraw());
            }
            return Some(self.repeat_start(rest));
        }
        if word.eq_ignore_ascii_case("SystemInfo") {
            self.hud.cmd.set_last("SystemInfo");
            for l in self.system_info_lines() {
                self.hud.cmd.message(l);
            }
            self.sync();
            return Some(redraw());
        }
        if word.eq_ignore_ascii_case("About") || word.eq_ignore_ascii_case("AboutNarwhal3D") {
            self.hud.cmd.set_last("About");
            self.hud.cmd.message(format!(
                "Narwhal 3D {} -- license GPL-3.0-or-later -- source \
                 https://github.com/ContributionRich/Narwhal3D",
                version()
            ));
            self.hud
                .cmd
                .message("About: the About window is not implemented yet");
            self.sync();
            return Some(redraw());
        }
        None
    }

    /// The SystemInfo lines.
    pub(super) fn system_info_lines(&self) -> Vec<String> {
        let threads = std::thread::available_parallelism().map_or(0, |n| n.get());
        let gfx = self
            .gpu_adapter
            .clone()
            .unwrap_or_else(|| "not known in this session (no window)".into());
        let exact = if cfg!(feature = "exact") {
            "built in"
        } else {
            "not built in"
        };
        vec![
            format!("Narwhal 3D {}", version()),
            format!(
                "Operating system: {} {}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
            format!("Processor threads: {threads}"),
            format!("Graphics adapter: {gfx}"),
            format!("Window: {} x {}", self.width, self.height),
            format!("Exact kernel: {exact}"),
            "SystemInfo: the System Information window is not implemented yet".into(),
        ]
    }

    /// A command name Repeat may run: one the host or the catalog answers to.
    fn repeatable(&self, name: &str) -> bool {
        let first = name.split_whitespace().next().unwrap_or("");
        let first = first.trim_start_matches(['_', '-', '!', '\'']);
        !first.is_empty()
            && (HOST_RUN_COMMANDS
                .iter()
                .any(|c| c.eq_ignore_ascii_case(first))
                || HOST_DISPATCH_KEYS
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(first))
                || crate::help_lines::help_line(first).is_some()
                || self.runner.resolve(first).is_some())
    }

    /// Starts repeating `name` (runs it the first time now).
    fn repeat_start(&mut self, name: &str) -> Changed {
        // The English-name / transparent / macro prefixes (`_Circle`, `*_Circle`) name
        // the same command; the command line runs it by its bare name.
        let name = name
            .trim()
            .trim_start_matches(['_', '!', '\'', '*'])
            .trim_start();
        let first = name.split_whitespace().next().unwrap_or("");
        let bare = first.trim_start_matches(['_', '-', '!', '\'', '*']);
        if bare.eq_ignore_ascii_case("Repeat") {
            self.hud.cmd.message("Repeat: Repeat cannot repeat itself");
            self.sync();
            return redraw();
        }
        if !self.repeatable(name) {
            self.hud.cmd.message(format!(
                "Repeat: unknown command {}",
                narwhal_command_core::text::repr(name)
            ));
            self.sync();
            return redraw();
        }
        self.repeat = Some(Repeating {
            name: name.to_string(),
            runs: 0,
        });
        self.hud
            .cmd
            .message(format!("Repeat: repeating {name}; press Esc to stop"));
        self.repeat_poll()
    }

    /// Nothing owns the command line: the repeated command has finished.
    fn repeat_idle(&mut self) -> bool {
        self.sync();
        !self.hud.cmd.active
            && !self.repeat_ask
            && self.busy().is_none()
            && !self.prompt_owned()
            && !self.exact_job_running()
    }

    /// The event loop's turn for Repeat: when the repeated command has finished, it
    /// starts again (never waits).
    pub fn repeat_poll(&mut self) -> Changed {
        let Some(r) = self.repeat.clone() else {
            return Changed::default();
        };
        if !self.repeat_idle() {
            return Changed::default();
        }
        if r.runs >= MAX_REPEATS {
            self.repeat = None;
            self.hud.cmd.message(format!(
                "Repeat: {} ran {MAX_REPEATS} times; repeating stopped",
                r.name
            ));
            self.sync();
            return redraw();
        }
        if let Some(rep) = self.repeat.as_mut() {
            rep.runs += 1;
        }
        let mut c = self.run_name(&r.name);
        if self.repeat_idle() {
            self.repeat = None;
            self.hud.cmd.message(format!(
                "Repeat: {} asks for no input, so it ran once; repeating stopped",
                r.name
            ));
        }
        self.sync();
        c.redraw = true;
        c
    }

    /// A line typed at "Command to repeat:"; Enter alone cancels.
    pub(super) fn repeat_input(&mut self, line: &str) -> Changed {
        self.repeat_ask = false;
        let name = line.trim().trim_start_matches('*').trim();
        if name.is_empty() {
            return self.repeat_cancel();
        }
        self.repeat_start(name)
    }

    /// Esc at "Command to repeat:".
    pub(super) fn repeat_cancel(&mut self) -> Changed {
        self.repeat_ask = false;
        self.hud.cmd.message("Repeat cancelled");
        self.sync();
        redraw()
    }

    /// Esc while repeating: the running command is cancelled as usual and repeating
    /// stops. Returns whether it was repeating.
    pub(super) fn repeat_stop_on_esc(&mut self) -> bool {
        self.repeat.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::app;
    use super::*;

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn typed(a: &mut App, text: &str) {
        a.type_text(text);
        a.repeat_poll();
    }

    /// Repeat Circle: every finished circle starts Circle again, each circle its own
    /// Undo step; Esc cancels the running Circle and stops repeating.
    #[test]
    fn repeat_restarts_the_command_until_esc() {
        let mut a = app();
        typed(&mut a, "Repeat\n");
        assert_eq!(a.prompt(), "Command to repeat:");
        let before = steps(&a);
        typed(&mut a, "Circle\n");
        assert!(said(&a).contains("Repeat: repeating Circle; press Esc to stop"));
        typed(&mut a, "0,0,0\n2\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert!(a.repeat.is_some(), "still repeating");
        assert!(a.hud.cmd.active, "Circle started again");
        typed(&mut a, "5,0,0\n1\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(steps(&a), before + 2, "one Undo step per circle");
        assert_eq!(a.repeat.as_ref().map(|r| r.runs), Some(3));
        typed(&mut a, "\u{1b}");
        assert!(a.repeat.is_none(), "Esc stops repeating");
        assert!(!a.hud.cmd.active, "and cancels the running Circle");
        assert!(said(&a).ends_with("Repeat: stopped"), "{}", said(&a));
        a.repeat_poll();
        assert!(!a.hud.cmd.active, "nothing restarts after Esc");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// `*Circle` is Repeat Circle; the name on Repeat's line needs no prompt.
    #[test]
    fn star_prefix_and_same_line_name_repeat() {
        let mut a = app();
        typed(&mut a, "*Circle\n");
        assert_eq!(a.repeat.as_ref().map(|r| r.name.as_str()), Some("Circle"));
        typed(&mut a, "0,0,0\n2\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert!(a.hud.cmd.active);
        typed(&mut a, "\u{1b}");
        let mut a = app();
        typed(&mut a, "Repeat Circle\n");
        assert_eq!(a.repeat.as_ref().map(|r| r.runs), Some(1));
        assert!(a.hud.cmd.active);
    }

    /// `*Name` behind macro prefixes repeats too; `*` alone asks which command; a
    /// `*Name` command that asks for nothing runs once and stops (FIX-QUEUE B28/4).
    #[test]
    fn star_prefix_behind_macro_prefixes_and_bare_star() {
        for line in ["_*Circle\n", "! *Circle\n", "!_*_Circle\n", "* Circle\n"] {
            let mut a = app();
            typed(&mut a, line);
            assert!(a.repeat.is_some(), "{line:?}: {}", said(&a));
            assert!(a.hud.cmd.active, "{line:?}: Circle started");
            typed(&mut a, "0,0,0\n2\n");
            assert_eq!(a.scene.doc.objects.len(), 1, "{line:?}");
            assert!(a.hud.cmd.active, "{line:?}: Circle started again");
            typed(&mut a, "\u{1b}");
            assert!(a.repeat.is_none());
        }
        let mut a = app();
        typed(&mut a, "*\n");
        assert_eq!(a.prompt(), "Command to repeat:");
        typed(&mut a, "Circle\n");
        assert!(a.repeat.is_some() && a.hud.cmd.active);
        typed(&mut a, "\u{1b}");
        let mut a = app();
        typed(&mut a, "*SelAll\n");
        assert!(
            said(&a)
                .ends_with("Repeat: SelAll asks for no input, so it ran once; repeating stopped"),
            "{}",
            said(&a)
        );
        assert!(a.repeat.is_none() && !a.hud.cmd.active);
    }

    /// An unknown name is refused by name; a command asking for nothing runs once and
    /// repeating stops with a message; Esc at the prompt cancels it.
    #[test]
    fn repeat_refuses_unknown_and_stops_on_inputless_commands() {
        let mut a = app();
        typed(&mut a, "Repeat Zzqx\n");
        assert!(
            said(&a).contains("Repeat: unknown command 'Zzqx'"),
            "{}",
            said(&a)
        );
        assert!(a.repeat.is_none());
        typed(&mut a, "Repeat Repeat\n");
        assert!(said(&a).contains("Repeat: Repeat cannot repeat itself"));
        assert!(a.repeat.is_none());
        typed(&mut a, "Repeat SelAll\n");
        assert!(
            said(&a)
                .ends_with("Repeat: SelAll asks for no input, so it ran once; repeating stopped"),
            "{}",
            said(&a)
        );
        assert!(a.repeat.is_none());
        typed(&mut a, "Repeat\n\u{1b}");
        assert!(said(&a).ends_with("Repeat cancelled"), "{}", said(&a));
        assert!(!a.hud.cmd.active);
    }

    /// SystemInfo and About report without changing the document or making an Undo step.
    #[test]
    fn system_info_and_about_report_and_change_nothing() {
        let mut a = app();
        let before = steps(&a);
        typed(&mut a, "SystemInfo\n");
        let s = said(&a);
        assert!(s.contains(&format!("Narwhal 3D {}", version())), "{s}");
        assert!(
            s.contains(&format!(
                "Operating system: {} {}",
                std::env::consts::OS,
                std::env::consts::ARCH
            )),
            "{s}"
        );
        assert!(s.contains("Processor threads: "), "{s}");
        assert!(s.contains("Graphics adapter: "), "{s}");
        assert!(
            s.ends_with("SystemInfo: the System Information window is not implemented yet"),
            "{s}"
        );
        typed(&mut a, "AboutNarwhal3D\n");
        let s = said(&a);
        assert!(s.contains("license GPL-3.0-or-later"), "{s}");
        assert!(
            s.ends_with("About: the About window is not implemented yet"),
            "{s}"
        );
        assert_eq!(steps(&a), before);
        assert!(a.scene.doc.objects.is_empty());
    }
}
