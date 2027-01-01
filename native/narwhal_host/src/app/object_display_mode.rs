// SPDX-License-Identifier: GPL-3.0-or-later
//! SetObjectDisplayMode (#1757): the selected objects draw in a display mode of their own,
//! in the active viewport or in all of them, whatever the viewport's mode is;
//! `Mode=UseViewport` gives them the viewport's again. The modes are openNURBS' own object
//! attribute (`ON_3dmObjectAttributes::m_dmref`), saved in the file. No geometry changes, and
//! a run that changes something is one Undo step.
//!
//! OURS: the background, the grid and the ground shadow stay the viewport's; `Viewport` is
//! Active unless given, as for SetDisplayMode.
use super::{App, Changed};
use crate::render::{parse_mode, Mode};
use narwhal_host_document as hd;

const NAME: &str = "SetObjectDisplayMode";
const USE_VIEWPORT: &str = "UseViewport";
const OPTIONS: &str = "Mode=UseViewport or a display mode, Viewport=Active|All";

/// A word of the command line or of the answer to its prompt.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Word {
    /// None: UseViewport.
    Mode(Option<Mode>),
    /// All viewports; None: the other choice.
    Viewport(Option<bool>),
}

fn word(text: &str) -> Result<Word, String> {
    let (option, value) = match text.split_once('=') {
        Some((option, value)) => (option.trim(), Some(value.trim())),
        None => (text.trim(), None),
    };
    if option.eq_ignore_ascii_case("Viewport") {
        return match value {
            None => Ok(Word::Viewport(None)),
            Some(v) if v.eq_ignore_ascii_case("All") => Ok(Word::Viewport(Some(true))),
            Some(v) if v.eq_ignore_ascii_case("Active") => Ok(Word::Viewport(Some(false))),
            Some(v) => Err(format!("Viewport must be Active or All, not \"{v}\"")),
        };
    }
    let mode = match value {
        Some(v) if option.eq_ignore_ascii_case("Mode") => v,
        Some(_) => return Err(format!("unknown option \"{text}\" (options: {OPTIONS})")),
        None => option,
    };
    if mode.eq_ignore_ascii_case(USE_VIEWPORT) {
        return Ok(Word::Mode(None));
    }
    parse_mode(mode).map(|m| Word::Mode(Some(m)))
}

/// An object's display modes after `mode` (None: UseViewport) is set in the viewport `view`
/// (None: in all of them). `views` are the viewports there are. Entries that hide the object
/// in a layout's detail are no display modes and stay.
fn changed(
    now: &[(hd::Id, hd::Id)],
    view: Option<hd::Id>,
    mode: Option<hd::Id>,
    views: &[hd::Id],
) -> Vec<(hd::Id, hd::Id)> {
    let hides = |m: &hd::Id| Some(*m) == hd::Id::parse_uuid(hd::HIDDEN_IN_DETAIL);
    let mut out = now.to_vec();
    let Some(view) = view else {
        out.retain(|(_, m)| hides(m));
        out.extend(mode.map(|m| (hd::Id::NIL, m)));
        return out;
    };
    out.retain(|(v, m)| *v != view || hides(m));
    let everywhere = |(v, m): &(hd::Id, hd::Id)| *v == hd::Id::NIL && !hides(m);
    let general = out.iter().find(|r| everywhere(r)).map(|r| r.1);
    match (mode, general) {
        // The mode it has in every other viewport: nothing special about this one.
        (Some(m), Some(g)) if m == g => {}
        (Some(m), _) => out.push((view, m)),
        // An entry can name a mode, not "the viewport's": the mode set for all viewports
        // becomes one entry for each of the others.
        (None, Some(g)) => {
            out.retain(|r| !everywhere(r));
            for &v in views {
                if v != view && out.iter().all(|r| r.0 != v) {
                    out.push((v, g));
                }
            }
        }
        (None, None) => {}
    }
    out
}

impl App {
    pub(super) fn object_mode_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.split_whitespace();
        let first = words.next()?.trim_start_matches(['_', '-', '!']);
        if !first.eq_ignore_ascii_case(NAME) {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        self.object_mode_all = false;
        let mut mode = None;
        for w in words {
            match word(w) {
                Ok(Word::Mode(m)) if mode.is_none() => mode = Some(m),
                Ok(Word::Mode(_)) => {
                    return Some(self.object_mode_say(&format!("unknown option \"{w}\"")))
                }
                Ok(Word::Viewport(all)) => {
                    self.object_mode_all = all.unwrap_or(!self.object_mode_all)
                }
                Err(e) => return Some(self.object_mode_say(&e)),
            }
        }
        if self.scene.selected.is_empty() {
            return Some(self.object_mode_say("select objects first"));
        }
        Some(match mode {
            Some(mode) => self.set_object_mode(mode),
            None => {
                self.prop_prompt = Some(NAME);
                self.object_mode_ask()
            }
        })
    }

    fn object_mode_say(&mut self, text: &str) -> Changed {
        self.hud.cmd.message(format!("{NAME}: {text}"));
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    fn object_mode_ask(&mut self) -> Changed {
        // As a word an option can be: X-Ray is typed XRay.
        let modes: Vec<String> = (Mode::IMPLEMENTED.iter())
            .map(|m| m.name().replace('-', ""))
            .collect();
        let all = if self.object_mode_all {
            "All"
        } else {
            "Active"
        };
        self.hud.cmd.message(format!(
            "Display mode ( {USE_VIEWPORT}  {}  Viewport={all} ):",
            modes.join("  ")
        ));
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The typed or clicked answer to the prompt. What is not understood is refused, and the
    /// prompt stays.
    pub(super) fn object_mode_input(&mut self, line: &str) -> Changed {
        self.hud.cmd.clear();
        if line.trim().is_empty() {
            self.prop_prompt = None;
            self.hud.cmd.message(format!("{NAME}: cancelled"));
            self.sync();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let mut chosen = None;
        for w in line.split_whitespace() {
            match word(w) {
                Ok(Word::Mode(m)) => chosen = Some(m),
                Ok(Word::Viewport(all)) => {
                    self.object_mode_all = all.unwrap_or(!self.object_mode_all)
                }
                Err(e) => {
                    self.hud.cmd.message(format!("{NAME}: {e}"));
                    return self.object_mode_ask();
                }
            }
        }
        match chosen {
            None => self.object_mode_ask(),
            Some(mode) => {
                self.prop_prompt = None;
                self.set_object_mode(mode)
            }
        }
    }

    fn set_object_mode(&mut self, mode: Option<Mode>) -> Changed {
        let (text, changed) = match self.try_set_object_mode(mode) {
            Ok(done) => done,
            Err(e) => (e, false),
        };
        self.hud.cmd.message(format!("{NAME}: {text}"));
        self.sync();
        Changed {
            redraw: true,
            upload: changed,
            geometry: changed,
        }
    }

    fn try_set_object_mode(&mut self, mode: Option<Mode>) -> Result<(String, bool), String> {
        self.ensure_authority()?;
        let chosen = self.scene.selected_ids();
        let views: Vec<hd::Id> = (self.scene.views.iter())
            .map(|v| crate::viewport_id(v.id))
            .collect();
        let active = &self.scene.views[self.scene.active];
        let view = (!self.object_mode_all).then(|| crate::viewport_id(active.id));
        let place = match view {
            Some(_) => format!("in {}", active.name),
            None => "in all viewports".into(),
        };
        let id = mode.map(Mode::document_id);
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let edits: Vec<_> = (chosen.iter())
            .filter_map(|&o| a.doc.object(hd::Id(o)))
            .filter_map(|o| {
                let now = &o.attributes.display_modes;
                let new = changed(now, view, id, &views);
                (new != *now).then_some((o.id, new))
            })
            .collect();
        if edits.is_empty() {
            return Ok(("nothing to change".into(), false));
        }
        let count = edits.len();
        let mut t = a.doc.begin(NAME);
        for (id, modes) in edits {
            if let Err(e) = t.set_object_display_modes(id, modes) {
                t.cancel();
                return Err(e.message().to_string());
            }
        }
        t.commit();
        self.history.refresh_all(&mut self.scene.doc)?;
        // The caller rebuilds the display; the objects stay selected.
        self.scene.keep_after_rebuild = chosen;
        let what = mode.map_or("the viewport's mode", Mode::name);
        Ok((format!("{count} object(s) set to {what} {place}"), true))
    }
}

#[cfg(test)]
#[path = "object_display_mode_tests.rs"]
mod tests;
