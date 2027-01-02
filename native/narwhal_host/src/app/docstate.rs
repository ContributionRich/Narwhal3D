//! Document-state commands the host runs itself: LayerStateManager and NamedSelections
//! (their command-line forms), Audit, autosave in the idle loop and the startup offer to
//! reopen a recovery file.
//!
//! MEASURED (help: NamedSelections) options List, Save, Select, Delete; (help: layer.htm
//! LayerStateManager) Save and Restore a named layer configuration, Import the layer states
//! of a .3dm file (#485). The prompts follow the
//! app's LayerStateManagerCmd ("Layer state name:"). OURS: Audit with no file audits the
//! open document (the reference CAD application asks for a file; `Audit <path>` does that).
//! MEASURED (reference help: NamedSelections): Save on a taken name asks Replace or Add
//! (Replace=Off adds the selection to the set); Rename renames a set.
use super::{App, Changed};
use narwhal_host_document as hd;
use narwhal_host_document::autosave::{pending_recoveries, Autosave, AutosaveSettings, Recovery};

/// A document-state command waiting for typed input.
#[derive(Clone, Debug)]
pub(super) enum DocPrompt {
    /// `LayerStateManager` (false) / `NamedSelections` (true): the option, then a name.
    States {
        selections: bool,
        option: Option<String>,
    },
    /// Reopen a recovery file? (Yes/No)
    Recover(Recovery),
    /// Save the unsaved changes before New/Open/Close/Exit? (the document's guard
    /// holds what was asked about).
    Unsaved { action: super::unsaved::Replace },
    /// `Workspace`: the choice, then a name or a file (`workspaces`).
    Workspace(Option<super::workspaces::Choice>),
    /// `ImportAnnotationStyles`: its option, then a file (`import_styles`).
    ImportStyles { overwrite: bool },
    /// `Layout`: its options and the page's name (`layouts`).
    Layout(super::layouts::NewPage),
    /// `Layouts`: what to do, to which page, and what it becomes (`layouts`).
    Layouts(super::layouts::Manage),
    /// `-DocumentNotes`: an option, or the text it takes (`notes`).
    Notes(super::notes::Ask),
    /// Typed `Units`: the unit prompt or the scale question (`units_typed`).
    Units(super::units_typed::UnitsAsk),
    /// Discard changes and revert to the saved file? (Yes/No) (`revert`).
    Revert(std::path::PathBuf),
    /// NamedSelections: a second question about the set of this name.
    NamedSel(NamedAsk),
}

/// The NamedSelections questions after the set's name.
#[derive(Clone, Debug)]
pub(super) enum NamedAsk {
    /// Save on a name that is taken: Replace or Add (reference help)?
    Exists(String),
    /// Rename: the new name of this set.
    RenameTo(String),
}

const LAYER_OPTIONS: [&str; 5] = ["List", "Save", "Restore", "Delete", "Import"];
const SELECTION_OPTIONS: [&str; 5] = ["List", "Save", "Select", "Delete", "Rename"];

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

/// "; not in this document: A::C", or nothing.
fn not_here(paths: &[String]) -> String {
    if paths.is_empty() {
        return String::new();
    }
    format!("; not in this document: {}", paths.join(", "))
}

/// The layer states of the .3dm file at `path`, added in one Undo step. What cannot be read
/// changes nothing.
fn import_layer_states(a: &mut crate::authority::Authority, path: &str) -> Result<String, String> {
    let file = hd::Document::open_3dm(&super::nzcmds::user_path(path)).map_err(|e| {
        let why = e.message().trim();
        format!("cannot read \"{path}\" as a .3dm file: {why}")
    })?;
    let done = a
        .step("LayerStateManager", |t| t.import_layer_states(&file))
        .map_err(|e| format!("\"{path}\": {e}"))?;
    let mut each = Vec::new();
    for s in &done {
        let mut line = format!("\"{}\"", s.name);
        if s.name != s.name_in_file {
            line += &format!(" (\"{}\" is taken)", s.name_in_file);
        }
        line += &not_here(&s.missing);
        if s.nameless > 0 {
            line += &format!("; {} layer(s) that the file no longer has", s.nameless);
        }
        each.push(line);
    }
    let n = done.len();
    let what = if n == 1 { "state" } else { "states" };
    Ok(format!("Imported {n} layer {what}: {}", each.join(". ")))
}

impl App {
    /// LayerStateManager / NamedSelections / Audit, typed with or without their answers
    /// ("NamedSelections Save Top").
    pub(super) fn doc_state_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.split_whitespace();
        let word = words.next()?.trim_start_matches(['_', '-']);
        let rest: Vec<&str> = words.collect();
        if word.eq_ignore_ascii_case("Audit") {
            return Some(self.audit(&rest.join(" ")));
        }
        // The rest as typed: a file name may have two spaces in a row.
        let typed = line.trim_start().split_once(char::is_whitespace);
        let typed = typed.map_or("", |r| r.1.trim());
        if word.eq_ignore_ascii_case("Workspace") {
            return Some(self.workspace_command(typed));
        }
        if word.eq_ignore_ascii_case(super::import_styles::NAME) {
            return Some(self.import_styles_command(typed));
        }
        if word.eq_ignore_ascii_case(super::layouts::LAYOUT) {
            return Some(self.layout_command(typed));
        }
        if word.eq_ignore_ascii_case(super::layouts::LAYOUTS) {
            return Some(self.layouts_command(typed));
        }
        if word.eq_ignore_ascii_case(super::notes::NAME) {
            let first = line.trim_start().trim_start_matches('_');
            return Some(self.notes_command(typed, first.starts_with('-')));
        }
        let selections = if word.eq_ignore_ascii_case("NamedSelections") {
            true
        } else if word.eq_ignore_ascii_case("LayerStateManager") {
            false
        } else {
            return None;
        };
        self.hud.cmd.set_last(word);
        self.doc_prompt = Some(DocPrompt::States {
            selections,
            option: None,
        });
        if rest.is_empty() {
            self.ask_states();
            return Some(quiet());
        }
        let mut c = self.doc_prompt_input(rest[0]);
        if rest.len() > 1 && self.doc_prompt.is_some() {
            c = self.doc_prompt_input(&rest[1..].join(" "));
        }
        Some(c)
    }

    pub(super) fn ask_states(&mut self) {
        let text = match &self.doc_prompt {
            Some(DocPrompt::States {
                selections,
                option: None,
            }) => {
                let (cmd, opts) = if *selections {
                    ("NamedSelections", &SELECTION_OPTIONS[..])
                } else {
                    ("LayerStateManager", &LAYER_OPTIONS[..])
                };
                format!("{cmd}: choose {}", opts.join(", "))
            }
            Some(DocPrompt::States {
                selections: true, ..
            }) => "Selection set name:".into(),
            Some(DocPrompt::States {
                option: Some(o), ..
            }) if o == "Import" => "File to import layer states from (.3dm):".into(),
            Some(DocPrompt::States { .. }) => "Layer state name:".into(),
            Some(DocPrompt::Recover(r)) => format!(
                "A previous session left unsaved work ({}). Reopen it? (Yes/No)",
                r.original
                    .as_ref()
                    .map_or_else(|| r.file.display().to_string(), |p| p.display().to_string())
            ),
            Some(DocPrompt::Unsaved { .. }) => self.unsaved_question(),
            Some(DocPrompt::Units(u)) => u.prompt(),
            Some(DocPrompt::Revert(p)) => super::revert::question_of(p),
            Some(DocPrompt::Workspace(c)) => App::workspace_question(*c),
            Some(DocPrompt::ImportStyles { overwrite }) => App::import_styles_question(*overwrite),
            Some(DocPrompt::Layout(p)) => self.layout_question(p),
            Some(DocPrompt::Layouts(m)) => self.layouts_question(m),
            Some(DocPrompt::NamedSel(NamedAsk::Exists(n))) => {
                format!("Selection set \"{n}\" exists. Replace or Add? (Replace/Add):")
            }
            Some(DocPrompt::NamedSel(NamedAsk::RenameTo(n))) => {
                format!("New name for selection set \"{n}\":")
            }
            Some(DocPrompt::Notes(ask)) => self.notes_question(*ask),
            None => return,
        };
        if matches!(self.doc_prompt, Some(DocPrompt::Recover(_))) {
            self.sync();
            self.hud.cmd.message(text);
            return;
        }
        self.post_ask(text);
    }

    /// Esc on a waiting document-state prompt.
    pub(super) fn doc_prompt_cancel(&mut self) -> Changed {
        let was = self.doc_prompt.take();
        let what = match was {
            Some(DocPrompt::Recover(r)) => self.recovery_notice(&r),
            Some(DocPrompt::Unsaved { action }) => {
                return self.unsaved_input(action, "cancel");
            }
            Some(DocPrompt::Units(_)) => "Units cancelled".into(),
            Some(DocPrompt::Revert(_)) => "Revert cancelled".into(),
            Some(DocPrompt::ImportStyles { .. }) => "ImportAnnotationStyles cancelled".into(),
            Some(DocPrompt::Layout(_)) => "Layout cancelled".into(),
            Some(DocPrompt::Layouts(_)) => "Layouts cancelled".into(),
            Some(DocPrompt::Notes(_)) => "DocumentNotes cancelled".into(),
            _ => "Cancelled".into(),
        };
        self.hud.cmd.message(what);
        self.sync();
        quiet()
    }

    /// The typed answer to the waiting document-state prompt.
    pub(super) fn doc_prompt_input(&mut self, line: &str) -> Changed {
        let typed = line;
        let line = line.trim().trim_matches('"');
        let Some(prompt) = self.doc_prompt.take() else {
            return Changed::default();
        };
        match prompt {
            DocPrompt::Unsaved { action } => self.unsaved_input(action, line),
            DocPrompt::Units(u) => self.units_input(u, line),
            DocPrompt::Revert(p) => self.revert_input(p, line),
            DocPrompt::Workspace(c) => self.workspace_input(c, line),
            DocPrompt::ImportStyles { overwrite } => self.import_styles_input(overwrite, line),
            DocPrompt::Layout(p) => self.layout_input(p, line),
            DocPrompt::Layouts(m) => self.layouts_input(m, line),
            DocPrompt::NamedSel(ask) => self.named_sel_input(ask, line),
            // Quotes are part of a note.
            DocPrompt::Notes(ask) => self.notes_input(ask, typed),
            DocPrompt::Recover(r) => {
                let yes = ["yes", "y", "reopen"]
                    .iter()
                    .any(|w| line.eq_ignore_ascii_case(w));
                if !yes {
                    self.doc_prompt = Some(DocPrompt::Recover(r));
                    let c = self.doc_prompt_cancel();
                    let no = line.is_empty()
                        || line.eq_ignore_ascii_case("no")
                        || line.eq_ignore_ascii_case("n");
                    // Today's app never holds the command line for the recovery notice:
                    // a typed command runs (after the notice) instead of answering it.
                    return if no { c } else { self.run_name(line) };
                }
                let msg = self
                    .reopen_recovery(&r)
                    .unwrap_or_else(|e| format!("Recover: {e}"));
                self.hud.cmd.message(msg);
                self.sync();
                Changed {
                    redraw: true,
                    geometry: true,
                    upload: true,
                }
            }
            DocPrompt::States {
                selections,
                option: None,
            } => {
                if line.is_empty() {
                    return self.doc_prompt_cancel();
                }
                let opts = if selections {
                    &SELECTION_OPTIONS[..]
                } else {
                    &LAYER_OPTIONS[..]
                };
                let Some(opt) = opts.iter().find(|o| o.eq_ignore_ascii_case(line)) else {
                    self.doc_prompt = Some(DocPrompt::States {
                        selections,
                        option: None,
                    });
                    self.hud.cmd.message(format!("Unknown option \"{line}\""));
                    self.ask_states();
                    return quiet();
                };
                if *opt == "List" {
                    self.list_states(selections);
                    self.sync();
                    return quiet();
                }
                self.doc_prompt = Some(DocPrompt::States {
                    selections,
                    option: Some(opt.to_string()),
                });
                self.ask_states();
                quiet()
            }
            DocPrompt::States {
                selections,
                option: Some(opt),
            } => {
                if line.is_empty() {
                    return self.doc_prompt_cancel();
                }
                if selections && (opt == "Save" || opt == "Rename") {
                    let taken = (self.history.authority.as_ref())
                        .is_some_and(|a| a.doc.named_selections().iter().any(|s| s.name == line));
                    let ask = match opt.as_str() {
                        "Save" if taken => Some(NamedAsk::Exists(line.to_string())),
                        "Rename" if taken => Some(NamedAsk::RenameTo(line.to_string())),
                        "Rename" => {
                            let msg = format!("NamedSelections: no named selection \"{line}\"");
                            self.hud.cmd.message(msg);
                            self.sync();
                            return quiet();
                        }
                        _ => None,
                    };
                    if let Some(ask) = ask {
                        self.doc_prompt = Some(DocPrompt::NamedSel(ask));
                        self.ask_states();
                        return quiet();
                    }
                }
                self.states_action(selections, &opt, line)
            }
        }
    }

    /// The answer to a NamedSelections second question.
    fn named_sel_input(&mut self, ask: NamedAsk, line: &str) -> Changed {
        if line.is_empty() {
            return self.doc_prompt_cancel();
        }
        match ask {
            NamedAsk::Exists(name) => {
                let w = line.trim_start_matches('_').to_ascii_lowercase();
                let pick = |o: &str| o.starts_with(&w);
                if pick("replace") {
                    self.states_action(true, "Save", &name)
                } else if pick("add") {
                    self.states_action(true, "Add", &name)
                } else {
                    self.hud.cmd.message(format!("Unknown option \"{line}\""));
                    self.doc_prompt = Some(DocPrompt::NamedSel(NamedAsk::Exists(name)));
                    self.ask_states();
                    quiet()
                }
            }
            NamedAsk::RenameTo(from) => {
                let Some(a) = self.history.authority.as_mut() else {
                    self.hud.cmd.message("no document".to_string());
                    return quiet();
                };
                let msg = match a.step("NamedSelections", |t| t.rename_named_selection(&from, line))
                {
                    Ok(()) => format!("Renamed selection set \"{from}\" to \"{line}\""),
                    Err(e) => format!("NamedSelections: {e}"),
                };
                self.hud.cmd.message(msg);
                self.sync();
                quiet()
            }
        }
    }

    fn list_states(&mut self, selections: bool) {
        let Some(a) = self.history.authority.as_ref() else {
            self.hud.cmd.message("no document".to_string());
            return;
        };
        let names: Vec<String> = if selections {
            a.doc
                .named_selections()
                .into_iter()
                .map(|s| format!("{} ({} objects)", s.name, s.objects.len()))
                .collect()
        } else {
            a.doc.layer_states().into_iter().map(|s| s.name).collect()
        };
        let what = if selections {
            "selection sets"
        } else {
            "layer states"
        };
        if names.is_empty() {
            self.hud.cmd.message(format!("No {what}"));
        }
        for n in names {
            self.hud.cmd.message(n);
        }
    }

    fn states_action(&mut self, selections: bool, opt: &str, name: &str) -> Changed {
        let ids = self.selected_ids();
        let Some(a) = self.history.authority.as_mut() else {
            self.hud.cmd.message("no document".to_string());
            return quiet();
        };
        let cmd = if selections {
            "NamedSelections"
        } else {
            "LayerStateManager"
        };
        if selections && opt == "Select" {
            let found = a
                .doc
                .named_selections()
                .into_iter()
                .find(|s| s.name == name);
            let msg = match found {
                None => format!("{cmd}: no named selection \"{name}\""),
                Some(set) => {
                    let mut sel: Vec<u32> = (0..self.scene.doc.objects.len() as u32)
                        .filter(|&k| {
                            set.objects
                                .iter()
                                .any(|i| i.0 == self.scene.doc.objects[k as usize].id)
                        })
                        .collect();
                    sel.sort_unstable();
                    let n = sel.len();
                    self.scene.selected = sel;
                    format!("Selected {n} object(s) from \"{name}\"")
                }
            };
            self.hud.cmd.message(msg);
            self.sync();
            return Changed {
                redraw: true,
                upload: true,
                ..Default::default()
            };
        }
        let done = match (selections, opt) {
            (true, "Save" | "Add") => {
                a.doc.clear_selection();
                for id in &ids {
                    a.doc.select(*id, true);
                }
                let replace = opt == "Save";
                let r = a.step("NamedSelections", |t| {
                    t.save_named_selection_as(name, replace)
                });
                a.doc.clear_selection();
                let n = (a.doc.named_selections().iter().find(|s| s.name == name))
                    .map_or(0, |s| s.objects.len());
                r.map(|()| format!("Saved selection set \"{name}\" ({n} objects)"))
            }
            (true, _) => a
                .step("NamedSelections", |t| t.delete_named_selection(name))
                .map(|()| format!("Deleted selection set \"{name}\"")),
            (false, "Save") => a
                .step("LayerStateManager", |t| t.save_layer_state(name))
                .map(|()| format!("Saved layer state \"{name}\"")),
            (false, "Restore") => a
                .step("LayerStateManager", |t| t.restore_layer_state(name))
                .map(|n| {
                    let missing = not_here(&a.doc.layer_state_missing(name));
                    format!("Restored layer state \"{name}\" ({n} layer(s) changed){missing}")
                }),
            (false, "Import") => import_layer_states(a, name),
            (false, _) => a
                .step("LayerStateManager", |t| t.delete_layer_state(name))
                .map(|()| format!("Deleted layer state \"{name}\"")),
        };
        let done = done.map_err(|e| format!("{cmd}: {e}"));
        if selections {
            self.hud.cmd.message(done.unwrap_or_else(|e| e));
            self.sync();
            quiet()
        } else {
            self.keep_selection_after_edit(done)
        }
    }

    /// Audit: the open document, or `path` (read without opening it). Read-only.
    fn audit(&mut self, path: &str) -> Changed {
        self.hud.cmd.set_last("Audit");
        let path = path.trim().trim_matches('"');
        let report = if path.is_empty() {
            match self.history.authority.as_ref() {
                Some(a) => a.doc.audit().map_err(|e| e.message().to_string()),
                None => Err("no document".into()),
            }
        } else {
            // The file is read, never displayed: a broken file is what Audit is for.
            let p = std::path::Path::new(path);
            let narwhal = p
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("narwhal"));
            if narwhal {
                hd::Document::open_narwhal(p)
            } else {
                hd::Document::open_3dm(p)
            }
            .and_then(|d| d.audit())
            .map_err(|e| e.message().to_string())
        };
        match report {
            Err(e) => self.hud.cmd.message(format!("Audit: {e}")),
            Ok(issues) if issues.is_empty() => {
                self.hud.cmd.message("Audit: no problems found".to_string())
            }
            Ok(issues) => {
                self.hud
                    .cmd
                    .message(format!("Audit: {} problem(s) found", issues.len()));
                for i in issues {
                    self.hud.cmd.message(i.message);
                }
            }
        }
        self.sync();
        quiet()
    }

    // ---- autosave and recovery ------------------------------------------------------

    /// The idle loop's autosave tick. Follows the document: a replaced document (Open,
    /// recovery) finishes the old recovery file; a save under a new path moves it.
    /// `settings` None (tests, headless runs) never writes.
    pub fn autosave_tick(&mut self, now: std::time::Instant) -> Result<bool, String> {
        let Some(settings) = self.autosave_settings.clone() else {
            return Ok(false);
        };
        let Some(a) = self.history.authority.as_ref() else {
            return Ok(false);
        };
        let path = a.doc.path().map(|p| p.to_path_buf());
        let stale = self
            .autosave
            .as_ref()
            .is_some_and(|(g, _, _)| *g != self.generation);
        if stale {
            if let Some((_, _, old)) = self.autosave.take() {
                old.finish().map_err(|e| e.message().to_string())?;
            }
        }
        match &mut self.autosave {
            None => {
                let s = Autosave::new(settings, &a.doc).map_err(|e| e.message().to_string())?;
                self.autosave = Some((self.generation, path, s));
            }
            Some((_, seen, s)) if *seen != path => {
                s.document_saved(&a.doc)
                    .map_err(|e| e.message().to_string())?;
                *seen = path;
            }
            Some(_) => {}
        }
        let (_, _, s) = self.autosave.as_mut().expect("set above");
        s.tick(&a.doc, now).map_err(|e| e.message().to_string())
    }

    /// A clean exit: any running autosave finishes and the recovery file is deleted.
    pub fn autosave_finish(&mut self) -> Result<(), String> {
        match self.autosave.take() {
            Some((_, _, s)) => s.finish().map_err(|e| e.message().to_string()),
            None => Ok(()),
        }
    }

    /// Startup: when a previous session left a recovery file in the AutoSave folder,
    /// offer to reopen the newest one. Returns whether it asked.
    pub fn offer_recovery(&mut self, settings: &AutosaveSettings) -> bool {
        let newest = pending_recoveries(&settings.folder)
            .ok()
            .and_then(|v| v.into_iter().next());
        let Some(r) = newest else { return false };
        self.doc_prompt = Some(DocPrompt::Recover(r));
        self.ask_states();
        true
    }

    /// MEASURED file_commands.recovery_notice: today's one command-line line about the
    /// recovery copies an earlier session left.
    pub(super) fn recovery_notice(&self, r: &Recovery) -> String {
        let folder = self
            .autosave_settings
            .as_ref()
            .map(|s| s.folder.clone())
            .or_else(|| r.file.parent().map(std::path::Path::to_path_buf));
        let count = folder
            .and_then(|f| pending_recoveries(&f).ok())
            .map_or(1, |v| v.len().max(1));
        format!(
            "Unsaved work from an earlier session was kept: {} ({count} recovery file(s)) -- Open it to continue",
            r.file.display()
        )
    }

    /// Another command starts (toolbar, menu, typed or a viewport pick): every prompt
    /// still waiting is cancelled first, with its own Esc message, so no prompt stays
    /// silently pending behind the new command (the recovery offer once held every
    /// later shortcut "busy").
    pub(super) fn retire_prompts(&mut self) {
        if self.doc_prompt.is_some() {
            let _ = self.doc_prompt_cancel();
        }
        if self.inserting.is_some() {
            let _ = self.insert_cancel();
        }
        if self.picturing.is_some() || self.picture_wait {
            let _ = self.picture_cancel();
        }
        if self.annotating.is_some() {
            let _ = self.annotation_cancel();
        }
        if self.tooling.is_some() {
            let _ = self.tool_cancel();
        }
        if self.sel_rect_cmd.take().is_some() {
            self.hud.sel_rect = None;
            self.hud.cmd.message("Selection cancelled".to_string());
        }
        if self.gum_typed.take().is_some() {
            self.hud.cmd.message("Gumball: cancelled");
        }
        if let Some(which) = self.prop_prompt.take() {
            self.hud.cmd.message(format!("{which}: cancelled"));
        }
        if self.renaming.take().is_some() {
            self.hud.cmd.message("Rename layer: cancelled");
        }
        if self.pick_for.is_some() {
            let _ = self.pick_for_cancel();
        }
        if self.gum_menu.strength_prompt {
            self.gum_menu.strength_prompt = false;
            self.hud.cmd.message("Gumball: drag strength unchanged");
        }
    }

    /// The welcome window closed: a document prompt asked behind it is asked again on
    /// the now-visible command line.
    pub fn welcome_closed(&mut self) -> Changed {
        if self.doc_prompt.is_some() {
            self.ask_states();
        }
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// Accepting the recovery offer: the recovery file is staged by the load executor
    /// (#1136), then committed by [`App::commit_recovery`].
    fn reopen_recovery(&mut self, r: &Recovery) -> Result<String, String> {
        self.begin_load(
            r.file.clone(),
            super::lifecycle::LoadKind::Recover(r.clone()),
        )
    }

    /// Makes a hydrated recovery document the live document (fresh history, modified,
    /// the autosave resumed on the same recovery file).
    pub(super) fn commit_recovery(
        &mut self,
        doc: hd::Document,
        r: &Recovery,
    ) -> Result<String, String> {
        let shown = crate::authority::display_cache(&doc)?;
        let settings = self
            .autosave_settings
            .clone()
            .unwrap_or_else(|| AutosaveSettings {
                minutes: narwhal_host_document::autosave::DEFAULT_MINUTES,
                folder: r
                    .file
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .to_path_buf(),
                keep: narwhal_host_document::autosave::KEEP,
            });
        let resumed = Autosave::resume(settings, &doc, r).map_err(|e| e.message().to_string())?;
        if let Some((_, _, mut old)) = self.autosave.take() {
            if old.file() == r.file {
                old.wait().map_err(|e| e.message().to_string())?;
            } else {
                old.finish().map_err(|e| e.message().to_string())?;
            }
        }
        let path = doc.path().map(std::path::Path::to_path_buf);
        let authority = crate::authority::Authority::from_document(doc);
        let n = shown.objects.len();
        self.history = crate::edit::History::with_authority(authority);
        self.generation += 1;
        self.scene.replace_document(shown);
        self.autosave = Some((self.generation, path, resumed));
        Ok(format!("Recovered {n} object(s); save to keep them"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::*;
    use narwhal_ui_core::routing::Key;

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    fn scratch() -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("nw-host-docstate-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// LayerStateManager Save / Restore / Delete are one Undo step each and restore the
    /// layers' visibility; the command line asks option then name.
    #[test]
    fn layer_states_save_restore_delete() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        let layer = doc(&a).layers()[0].id;
        let undo = |a: &App| doc(a).undo_count();
        let n0 = undo(&a);
        typed(&mut a, "LayerStateManager\n");
        assert!(
            last(&a).contains("choose List, Save, Restore, Delete"),
            "{}",
            last(&a)
        );
        typed(&mut a, "Save\n");
        assert_eq!(last(&a), "Layer state name:");
        typed(&mut a, "Before\n");
        assert_eq!(undo(&a), n0 + 1, "{}", last(&a));
        a.history
            .authority
            .as_mut()
            .unwrap()
            .set_layer_flags(layer, Some(false), None)
            .unwrap();
        assert!(!doc(&a).layer(layer).unwrap().visible);
        let n1 = undo(&a);
        typed(&mut a, "LayerStateManager Restore Before\n");
        assert!(doc(&a).layer(layer).unwrap().visible, "{}", last(&a));
        assert_eq!(undo(&a), n1 + 1);
        typed(&mut a, "LayerStateManager List\n");
        assert_eq!(last(&a), "Before");
        typed(&mut a, "LayerStateManager Delete Before\n");
        assert!(doc(&a).layer_states().is_empty(), "{}", last(&a));
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).layer_states().len(), 1);
        typed(&mut a, "LayerStateManager Restore Nope\n");
        assert!(last(&a).contains("no layer state \"Nope\""), "{}", last(&a));
        // Esc leaves the prompt; the next line is a command again.
        typed(&mut a, "LayerStateManager\n");
        a.key(Key::Esc, 0, "");
        assert!(a.doc_prompt.is_none());
    }

    /// A file with layers A, B and A::C and the states "Draft" (all as they were made) and
    /// "Final" (A hidden, B locked, C hidden).
    fn states_file() -> std::path::PathBuf {
        let mut d = hd::Document::new().unwrap();
        let shown = hd::Layer {
            visible: true,
            locked: false,
            ..d.layers()[0].clone()
        };
        let mut t = d.begin("Layers");
        let ids = ["A", "B", "A::C"].map(|p| t.add_layer_path(p, &shown).unwrap());
        t.save_layer_state("Draft").unwrap();
        for (id, visible, locked) in [
            (ids[0], false, false),
            (ids[1], true, true),
            (ids[2], false, false),
        ] {
            let l = t.document().layer(id).unwrap().clone();
            let l = hd::Layer {
                visible,
                locked,
                ..l
            };
            t.set_layer(l).unwrap();
        }
        t.save_layer_state("Final").unwrap();
        t.commit();
        let file = scratch().join("layer states.3dm");
        d.save_3dm(&file).unwrap();
        file
    }

    /// An open document with the layers `paths`, all visible and unlocked.
    fn with_layers(paths: &[&str]) -> App {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        let h = a.history.authority.as_mut().unwrap();
        let shown = hd::Layer {
            visible: true,
            locked: false,
            ..h.doc.layers()[0].clone()
        };
        h.step("Layers", |t| {
            for p in paths {
                t.add_layer_path(p, &shown)?;
            }
            Ok(())
        })
        .unwrap();
        a
    }

    fn flags(a: &App, path: &str) -> (bool, bool) {
        let d = doc(a);
        let l = d.layer(d.layer_by_path(path).unwrap()).unwrap();
        (l.visible, l.locked)
    }

    fn state_names(a: &App) -> Vec<String> {
        doc(a).layer_states().into_iter().map(|s| s.name).collect()
    }

    /// Import (#485): both states of the file in one Undo step; Restore applies them to A
    /// and B, and names A::C, which is not here.
    #[test]
    fn layer_states_import_and_restore() {
        let file = states_file();
        let mut a = with_layers(&["A", "B"]);
        let n0 = doc(&a).undo_count();
        typed(&mut a, "LayerStateManager\nImport\n");
        assert_eq!(last(&a), "File to import layer states from (.3dm):");
        typed(&mut a, &format!("{}\n", file.display()));
        assert_eq!(
            last(&a),
            "Imported 2 layer states: \"Draft\"; not in this document: A::C. \"Final\"; not in \
             this document: A::C"
        );
        assert_eq!(state_names(&a), ["Draft", "Final"]);
        assert_eq!(doc(&a).undo_count(), n0 + 1);
        assert_eq!(
            (flags(&a, "A"), flags(&a, "B")),
            ((true, false), (true, false))
        );
        typed(&mut a, "LayerStateManager Restore Final\n");
        let said = last(&a);
        assert!(
            said.ends_with("(2 layer(s) changed); not in this document: A::C"),
            "{said}"
        );
        assert_eq!(
            (flags(&a, "A"), flags(&a, "B")),
            ((false, false), (true, true))
        );
        typed(&mut a, "Undo\nUndo\n");
        assert!(state_names(&a).is_empty());
        assert_eq!(doc(&a).undo_count(), n0);
    }

    /// OURS: a second import gets the next free numbers and leaves the first states alone.
    #[test]
    fn layer_states_import_twice() {
        let file = states_file();
        let mut a = with_layers(&["A", "B"]);
        let line = format!("LayerStateManager Import \"{}\"\n", file.display());
        typed(&mut a, &line);
        let first = doc(&a).layer_states();
        typed(&mut a, &line);
        let said = last(&a);
        assert!(
            said.contains("\"Draft (2)\" (\"Draft\" is taken); not in"),
            "{said}"
        );
        assert_eq!(
            state_names(&a),
            ["Draft", "Final", "Draft (2)", "Final (2)"]
        );
        assert_eq!(doc(&a).layer_states()[..2], first[..]);
        typed(&mut a, &line);
        assert_eq!(state_names(&a)[4..], ["Draft (3)", "Final (3)"]);
    }

    /// A missing path, a file that is not a .3dm and a .3dm without states: refused with
    /// the path, and nothing changes.
    #[test]
    fn layer_states_import_refusals() {
        let mut a = with_layers(&["A"]);
        let before = (doc(&a).undo_count(), doc(&a).layers().to_vec());
        let dir = scratch();
        let (text, plain) = (dir.join("notes.3dm"), dir.join("plain.3dm"));
        std::fs::write(&text, "not a model").unwrap();
        hd::Document::new().unwrap().save_3dm(&plain).unwrap();
        for (file, why) in [
            (dir.join("nowhere.3dm"), "as a .3dm file: "),
            (text, "as a .3dm file: "),
            (plain, "the file has no layer states"),
        ] {
            typed(
                &mut a,
                &format!("LayerStateManager Import {}\n", file.display()),
            );
            let said = last(&a);
            assert!(said.starts_with("LayerStateManager: "), "{said}");
            assert!(said.contains(&file.display().to_string()), "{said}");
            assert!(said.contains(why), "{said}");
            assert!(state_names(&a).is_empty() && a.doc_prompt.is_none());
        }
        assert_eq!((doc(&a).undo_count(), doc(&a).layers().to_vec()), before);
        // An empty line cancels the file prompt.
        typed(&mut a, "LayerStateManager\nImport\n\n");
        assert_eq!(last(&a), "Cancelled");
    }

    /// NamedSelections Save stores the selection (one Undo step), Select re-selects it,
    /// Delete removes the set.
    #[test]
    fn named_selections_save_select_delete() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n0,3,0\n4,3,0\n");
        a.scene.selected = vec![1];
        let n0 = doc(&a).undo_count();
        typed(&mut a, "NamedSelections\nSave\nTop\n");
        assert_eq!(doc(&a).undo_count(), n0 + 1, "{}", last(&a));
        assert_eq!(doc(&a).named_selections()[0].objects.len(), 1);
        a.scene.selected.clear();
        typed(&mut a, "NamedSelections Select Top\n");
        assert_eq!(a.scene.selected, vec![1], "{}", last(&a));
        typed(&mut a, "NamedSelections Delete Top\n");
        assert!(doc(&a).named_selections().is_empty(), "{}", last(&a));
        a.scene.selected.clear();
        typed(&mut a, "NamedSelections Save Empty\n");
        assert!(last(&a).contains("nothing is selected"), "{}", last(&a));
    }

    /// Reference help: Save on a taken name asks Replace or Add (never replaces silently);
    /// Add gives the set both selections, Replace only the new one; Rename keeps the
    /// objects and refuses a missing set.
    #[test]
    fn named_selections_save_on_a_taken_name_asks_and_rename_renames() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n0,3,0\n4,3,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "NamedSelections Save s\n");
        a.scene.selected = vec![1];
        let n0 = doc(&a).undo_count();
        typed(&mut a, "NamedSelections Save s\n");
        assert!(last(&a).contains("Replace or Add"), "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), n0, "nothing saved before the answer");
        assert_eq!(doc(&a).named_selections()[0].objects.len(), 1);
        typed(&mut a, "Maybe\n");
        assert!(
            last(&a).contains("Replace or Add"),
            "asks again: {}",
            last(&a)
        );
        typed(&mut a, "Add\n");
        assert_eq!(doc(&a).undo_count(), n0 + 1, "{}", last(&a));
        a.scene.selected.clear();
        typed(&mut a, "NamedSelections Select s\n");
        assert_eq!(a.scene.selected, vec![0, 1], "{}", last(&a));
        a.scene.selected = vec![1];
        typed(&mut a, "NamedSelections Save s\nReplace\n");
        a.scene.selected.clear();
        typed(&mut a, "NamedSelections Select s\n");
        assert_eq!(a.scene.selected, vec![1], "{}", last(&a));
        typed(&mut a, "NamedSelections Rename s\nt\n");
        assert_eq!(last(&a), "Renamed selection set \"s\" to \"t\"");
        let sets = doc(&a).named_selections();
        assert_eq!(
            (sets.len(), sets[0].name.as_str(), sets[0].objects.len()),
            (1, "t", 1)
        );
        typed(&mut a, "NamedSelections Rename nope\n");
        assert!(
            last(&a).contains("no named selection \"nope\""),
            "{}",
            last(&a)
        );
    }

    /// Audit reports a clean document as clean and refuses an unreadable file by name.
    #[test]
    fn audit_reports() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Audit\n");
        assert_eq!(last(&a), "Audit: no problems found");
        // A file with an invalid curve and a dangling block instance: both reported.
        let f = scratch().join("audit.3dm");
        hd::testing::write_audit_fixture(&f).unwrap();
        typed(&mut a, &format!("Audit {}\n", f.display()));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains(" problem(s) found"), "{t}");
        assert!(t.to_lowercase().contains("knot"), "{t}");
        typed(&mut a, "Audit /nonexistent/x.3dm\n");
        assert!(last(&a).starts_with("Audit: "), "{}", last(&a));
        assert_ne!(last(&a), "Audit: no problems found");
    }

    /// The idle tick writes a recovery file after an edit; a new session offers it and
    /// Yes reopens the work; a clean exit deletes the file.
    #[test]
    fn autosave_and_recovery() {
        let dir = scratch();
        let settings = AutosaveSettings::resolve(None, &dir, Some("0.000001"));
        let mut a = app();
        a.autosave_settings = Some(settings.clone());
        assert!(
            !a.autosave_tick(std::time::Instant::now()).unwrap(),
            "nothing changed yet"
        );
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(a.autosave_tick(std::time::Instant::now()).unwrap());
        a.autosave.as_mut().unwrap().2.wait().unwrap();
        // Crash: the file stays. A new session offers it.
        let mut b = app();
        assert!(b.offer_recovery(&settings));
        assert!(last(&b).contains("Reopen it? (Yes/No)"), "{}", last(&b));
        typed(&mut b, "Yes\n");
        assert_eq!(b.scene.doc.objects.len(), 1, "{}", last(&b));
        assert!(doc(&b).is_modified());
        assert_eq!(pending_recoveries(&settings.folder).unwrap().len(), 1);
        b.autosave_finish().unwrap();
        // A clean exit leaves nothing behind.
        a.autosave_finish().unwrap();
        assert!(!b.offer_recovery(&settings));
        std::fs::remove_dir_all(dir).ok();
    }
    #[cfg(feature = "exact")]
    #[test]
    fn recovery_offer_restores_exact_cylinder_without_touching_live_history() {
        let dir = scratch();
        let settings = AutosaveSettings::resolve(None, &dir, Some("0.000001"));
        let mut a = app();
        a.autosave_settings = Some(settings.clone());
        a.autosave_tick(std::time::Instant::now()).unwrap();
        typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
        assert_eq!(doc(&a).objects().count(), 1, "{}", last(&a));
        let expected = doc(&a).objects().next().unwrap().clone();
        assert_eq!(
            expected.master.as_ref().unwrap().summary["face_types"],
            serde_json::json!({"CYLINDER":1,"PLANE":2})
        );
        let archive = doc(&a).geometry_archive(expected.id).unwrap();
        let history = doc(&a).undo_count();
        let control_path = dir.join("control.narwhal");
        doc(&a)
            .narwhal_snapshot()
            .unwrap()
            .0
            .write(&control_path)
            .unwrap();
        let control = hd::Document::open_narwhal(&control_path).unwrap();
        assert!(a
            .autosave_tick(std::time::Instant::now() + std::time::Duration::from_secs(1))
            .unwrap());
        a.autosave.as_mut().unwrap().2.wait().unwrap();
        assert_eq!(doc(&a).undo_count(), history);
        typed(&mut a, "Undo\nRedo\n");
        assert_eq!(doc(&a).geometry_archive(expected.id).unwrap(), archive);
        drop(a); // leave the actual recovery file, as a crashed session does
        let mut b = app();
        assert!(b.offer_recovery(&settings));
        assert!(last(&b).contains("Reopen it? (Yes/No)"));
        typed(&mut b, "Yes\n");
        let actual = doc(&b).object(expected.id).unwrap();
        assert_eq!(
            actual.master.as_ref().unwrap().bintools,
            expected.master.as_ref().unwrap().bintools
        );
        assert_eq!(
            actual.master.as_ref().unwrap().summary,
            expected.master.as_ref().unwrap().summary
        );
        assert_eq!(actual.geometry.recipe(), expected.geometry.recipe());
        assert_eq!(
            actual.attributes,
            control.object(expected.id).unwrap().attributes
        );
        assert_eq!(
            doc(&b).geometry_archive(expected.id).unwrap(),
            control.geometry_archive(expected.id).unwrap()
        );
        assert_eq!(doc(&b).undo_count(), 0);
        assert!(doc(&b).is_modified());
        assert_eq!(
            pending_recoveries(&settings.folder).unwrap().len(),
            1,
            "accepting recovery must survive a second crash before Save"
        );
        let mut c = app();
        assert!(c.offer_recovery(&settings));
        b.autosave_finish().unwrap();
        assert!(pending_recoveries(&settings.folder).unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
