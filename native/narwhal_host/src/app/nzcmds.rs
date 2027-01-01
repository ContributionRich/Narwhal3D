// SPDX-License-Identifier: GPL-3.0-or-later
//! Setting, attribute and layer commands the host runs itself (#1303 slice C): SetSnap,
//! SetOrtho, ProjectOsnap, SnapToLocked, Rename, SetUserText, SetDocumentUserText,
//! OptionsImport, OptionsExport, ShowSelected, UnlockSelected, SetLayerToObject,
//! OneLayerOff, OneLayerOn, SelLayerNumber and Select.
//!
//! Each is ported from `narwhal3d/commands.py` / `narwhal3d/layer_commands.py` with the
//! same prompts, options and report lines. The prompt/option/step machine is
//! command_core's `Protocol` (the port of `Command._feed`); the decisions are the shared
//! Rust policies today's commands call: `mode_plan::decide` (ShowSelected /
//! UnlockSelected), `layer_commands::plan` (the layer commands), pure_core's
//! `user_text_policy` (SetUserText AttachTo=Object) and the selection policy
//! (`Select`, through `selcmds`). Every document change is ONE Undo record (one
//! host_document transaction); the setting commands and selections record none.
//!
//! * SetSnap / SetOrtho / ProjectOsnap / SnapToLocked (`_NewValueMixin`): the prompt
//!   shows the state, "<state>. New value ( On  Off  Toggle ):"; an option sets it,
//!   Enter keeps it. CullControlPolygon (#1538, `cull_points`) asks the same way; Enter
//!   toggles. SoftTransform (#1874, `soft_transform`) has three values; Enter sets them.
//! * OptionsImport / OptionsExport: the Alias scope only (the command catalog's alias
//!   table), the same `alias=macro` text and atomic import as `alias_table.py`.
use super::{iges_export, soft_transform, App, Changed};
use narwhal_command_core::layer_commands as lc;
use narwhal_command_core::other_commands::mode_plan as mp;
use narwhal_command_core::protocol::{
    Arg, Context, Descriptor, Next, OptionEvent, OptionKind, OptionSpec, Protocol, Step, StepKind,
    Value,
};
use narwhal_host_document as hd;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    SetSnap,
    SetOrtho,
    SetPlanar,
    ProjectOsnap,
    SnapToLocked,
    CullControlPolygon,
    SoftTransform,
    Rename,
    SetUserText,
    SetDocumentUserText,
    OptionsImport,
    OptionsExport,
    IgesExport,
    ShowSelected,
    UnlockSelected,
    SetLayerToObject,
    OneLayerOff,
    OneLayerOn,
    SelLayerNumber,
}

const KINDS: &[(&str, Kind)] = &[
    ("SetSnap", Kind::SetSnap),
    ("SetOrtho", Kind::SetOrtho),
    ("SetPlanar", Kind::SetPlanar),
    ("ProjectOsnap", Kind::ProjectOsnap),
    ("SnapToLocked", Kind::SnapToLocked),
    ("CullControlPolygon", Kind::CullControlPolygon),
    (soft_transform::NAME, Kind::SoftTransform),
    ("Rename", Kind::Rename),
    ("SetUserText", Kind::SetUserText),
    ("SetDocumentUserText", Kind::SetDocumentUserText),
    ("OptionsImport", Kind::OptionsImport),
    ("OptionsExport", Kind::OptionsExport),
    (iges_export::NAME, Kind::IgesExport),
    ("ShowSelected", Kind::ShowSelected),
    ("UnlockSelected", Kind::UnlockSelected),
    ("SetLayerToObject", Kind::SetLayerToObject),
    ("OneLayerOff", Kind::OneLayerOff),
    ("OneLayerOn", Kind::OneLayerOn),
    ("SelLayerNumber", Kind::SelLayerNumber),
];

/// The command names this module runs (for `HOST_RUN_COMMANDS`), Select included.
#[cfg(test)]
pub(super) fn names() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = KINDS.iter().map(|k| k.0).collect();
    v.push("Select");
    v
}

pub(super) struct Running {
    name: &'static str,
    kind: Kind,
    proto: Protocol,
    /// OneLayerOn's `Select=<name>` answer (`_LayerByNameOrObject._picked`).
    picked: Option<String>,
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

fn edited() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        geometry: true,
    }
}

fn mode(name: &str) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind: OptionKind::Mode,
        default: None,
    }
}

fn descriptor(
    name: &str,
    steps: &[(&str, StepKind)],
    options: Vec<OptionSpec>,
    preselect: usize,
    cancel_on_empty_set: bool,
    silent_empty_cancel: bool,
) -> Protocol {
    Protocol::new(Arc::new(Descriptor {
        name: name.into(),
        steps: steps.iter().map(|(p, k)| (p.to_string(), *k)).collect(),
        variable_points: false,
        options,
        preselect_names: preselect,
        cancel_on_empty_set,
        silent_empty_cancel,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    }))
}

fn protocol(kind: Kind, name: &str, iges: &hd::IgesOptions) -> Protocol {
    use StepKind::{Objects, ObjectsMulti, Text};
    let toggles = |a: &str, b: &str| vec![mode(a), mode(b), mode("Toggle")];
    match kind {
        Kind::SetSnap | Kind::SetOrtho | Kind::SetPlanar => {
            descriptor(name, &[], toggles("On", "Off"), 0, false, false)
        }
        Kind::ProjectOsnap | Kind::SnapToLocked | Kind::CullControlPolygon => {
            descriptor(name, &[], toggles("Enable", "Disable"), 0, false, false)
        }
        Kind::SoftTransform => {
            descriptor(name, &[], soft_transform::option_specs(), 0, false, false)
        }
        Kind::Rename => descriptor(
            name,
            &[("Select object to rename:", Objects), ("New name:", Text)],
            Vec::new(),
            1,
            false,
            false,
        ),
        Kind::SetUserText => descriptor(
            name,
            &[
                ("Select an object:", Objects),
                ("Text key:", Text),
                ("Text:", Text),
            ],
            vec![OptionSpec {
                name: "AttachTo".into(),
                kind: OptionKind::Enum(vec!["Attributes".into(), "Object".into()]),
                default: Some(Value::Text("Attributes".into())),
            }],
            1,
            false,
            false,
        ),
        Kind::SetDocumentUserText => descriptor(
            name,
            &[("Document text key:", Text), ("Document text:", Text)],
            Vec::new(),
            0,
            false,
            false,
        ),
        Kind::OptionsImport | Kind::OptionsExport => descriptor(
            name,
            &[("Alias file path:", Text)],
            Vec::new(),
            0,
            false,
            false,
        ),
        Kind::IgesExport => descriptor(
            name,
            &[(iges_export::PROMPT, Text)],
            iges_export::option_specs(iges),
            0,
            false,
            false,
        ),
        Kind::ShowSelected => descriptor(
            name,
            &[("Select objects to show:", ObjectsMulti)],
            Vec::new(),
            0,
            true,
            true,
        ),
        Kind::UnlockSelected => descriptor(
            name,
            &[("Select objects to unlock:", ObjectsMulti)],
            Vec::new(),
            0,
            true,
            true,
        ),
        Kind::SetLayerToObject => descriptor(
            name,
            &[("Select object on the layer to make current:", Objects)],
            Vec::new(),
            1,
            true,
            false,
        ),
        Kind::OneLayerOff => descriptor(
            name,
            &[("Select object on the layer to turn off:", Objects)],
            Vec::new(),
            1,
            true,
            false,
        ),
        Kind::OneLayerOn => descriptor(
            name,
            &[("Layer to keep on:", Text)],
            vec![OptionSpec {
                name: "Select".into(),
                kind: OptionKind::TextValue,
                default: None,
            }],
            0,
            true,
            false,
        ),
        Kind::SelLayerNumber => {
            descriptor(name, &[("Layer number:", Text)], Vec::new(), 0, true, false)
        }
    }
}

/// `os.path.abspath(os.path.expanduser(text.strip().strip('"')))`.
pub(super) fn user_path(text: &str) -> std::path::PathBuf {
    let t = text.trim().trim_matches('"');
    let expanded = match t.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", std::env::var("HOME").unwrap_or_default())
        }
        _ => t.to_string(),
    };
    let p = std::path::PathBuf::from(expanded);
    let abs = if p.is_absolute() {
        p
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    };
    // abspath normalizes `.` and `..` lexically.
    let mut out = std::path::PathBuf::new();
    for c in abs.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

fn repr(s: &str) -> String {
    narwhal_command_core::text::repr(s)
}

fn text_arg(p: &Protocol, i: usize) -> String {
    match p.args.get(i) {
        Some(Arg::Text(t)) => t.clone(),
        Some(Arg::Names(v)) => v.first().cloned().unwrap_or_default(),
        _ => String::new(),
    }
}

fn names_arg(p: &Protocol, i: usize) -> Vec<String> {
    match p.args.get(i) {
        Some(Arg::Names(v)) => v.clone(),
        Some(Arg::Text(t)) => vec![t.clone()],
        _ => Vec::new(),
    }
}

impl App {
    fn nzc_ctx_selection(&self) -> Vec<String> {
        self.selection_names()
    }

    /// The document object a typed or picked name means: its id string, else its
    /// document name (case-insensitive, `_attribute_object`). Hidden objects too.
    pub(super) fn nzc_resolve(&self, text: &str) -> Option<hd::Id> {
        let a = self.history.authority.as_ref()?;
        let want = text.trim();
        let by_id = a.doc.objects().find(|o| {
            crate::document::Object {
                id: o.id.0,
                color: [0; 4],
                geometry: crate::document::Geometry::Point([0.0; 3]),
            }
            .id_string()
                == want
        });
        let low = want.to_lowercase();
        by_id
            .or_else(|| {
                a.doc
                    .objects()
                    .find(|o| o.attributes.name.to_lowercase() == low)
            })
            .map(|o| o.id)
    }

    /// Starts one of this module's commands by name.
    pub(super) fn nzc_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        if word.eq_ignore_ascii_case("Select") {
            return Some(self.select_begin());
        }
        let &(name, kind) = KINDS.iter().find(|(n, _)| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        let mut proto = protocol(kind, name, &self.iges);
        let selection = self.nzc_ctx_selection();
        let ctx = Context {
            selection: &selection,
            ..Default::default()
        };
        if kind == Kind::SoftTransform {
            self.soft.show_in(&mut proto);
        }
        // ShowSelected / UnlockSelected decide at begin (`_SelectedStateCmd.begin`).
        if matches!(kind, Kind::ShowSelected | Kind::UnlockSelected) {
            let picked: Vec<hd::Id> = selection
                .iter()
                .filter_map(|n| self.nzc_resolve(n))
                .collect();
            match self.nzc_mode_plan(kind, mp::MODE_PLAN_BEGIN, &picked) {
                Ok(None) => {}
                Ok(Some(c)) => return Some(c),
                Err(e) => {
                    self.hud.cmd.message(format!("{name}: {e}"));
                    return Some(quiet());
                }
            }
            self.nzc = Some(Running {
                name,
                kind,
                proto,
                picked: None,
            });
            self.nzc_mode_display(Some(kind));
            self.nzc_ask();
            return Some(quiet());
        }
        let step = if proto.steps().is_empty() {
            Step {
                message: None,
                next: Next::Continue,
                clear_selection: false,
            }
        } else {
            proto.begin(&ctx)
        };
        self.nzc = Some(Running {
            name,
            kind,
            proto,
            picked: None,
        });
        Some(self.nzc_step(step))
    }

    fn nzc_state(&self, kind: Kind) -> Option<String> {
        let on = |b: bool| if b { "on" } else { "off" };
        let en = |b: bool| if b { "enabled" } else { "disabled" };
        Some(match kind {
            Kind::SetSnap => format!("Grid snap is {}", on(self.hud.flag("grid_snap"))),
            Kind::SetOrtho => format!("Ortho is {}", on(self.hud.flag("ortho"))),
            Kind::SetPlanar => format!("Planar is {}", on(self.hud.flag("planar"))),
            Kind::ProjectOsnap => format!("Osnap projection is {}", en(self.osnap.project)),
            Kind::SnapToLocked => {
                format!("Snap to locked objects {}", en(self.osnap.snap_to_locked))
            }
            Kind::CullControlPolygon => self.cull.state(),
            Kind::SoftTransform => self.soft.state(),
            _ => return None,
        })
    }

    /// The running command's prompt, shown on the command line like any command's
    /// (today's prompt line), never logged into the history.
    pub(super) fn nzc_prompt(&self) -> Option<String> {
        let r = self.nzc.as_ref()?;
        let base = self.nzc_state(r.kind).map(|s| {
            // OURS (#1874): several values, set together by Enter.
            if r.kind == Kind::SoftTransform {
                return format!("{s}. Press Enter to accept:");
            }
            // OURS (#1538): Enter toggles here; the others keep their value.
            let enter = if r.kind == Kind::CullControlPolygon {
                " <Toggle>"
            } else {
                ""
            };
            format!("{s}. New value{enter}:")
        });
        Some(r.proto.prompt_with_base(base.as_deref()))
    }

    fn nzc_ask(&mut self) {
        self.sync();
    }

    fn nzc_end(&mut self, msg: Option<String>, changed: bool) -> Changed {
        self.nzc = None;
        if let Some(m) = msg.filter(|m| !m.is_empty()) {
            self.hud.cmd.message(m);
        }
        self.sync();
        if changed {
            edited()
        } else {
            quiet()
        }
    }

    pub(super) fn nzc_cancel(&mut self) -> Changed {
        let name = self.nzc.as_ref().map(|r| r.name).unwrap_or_default();
        if self
            .nzc
            .as_ref()
            .is_some_and(|r| matches!(r.kind, Kind::ShowSelected | Kind::UnlockSelected))
        {
            self.nzc_mode_display(None);
        }
        self.nzc_end(Some(format!("{name} cancelled")), false)
    }

    /// SoftTransform with the option words that follow it on the line: all of them right, they
    /// are set at once; else the prompt stays open.
    pub(super) fn soft_transform_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.split_whitespace();
        let word = words.next()?.trim_start_matches(['_', '-', '!', '\'']);
        if !word.eq_ignore_ascii_case(soft_transform::NAME) {
            return None;
        }
        let mut changed = self.nzc_command(soft_transform::NAME)?;
        let taken: Vec<bool> = words
            .map(|option| self.soft_transform_option(option).1)
            .collect();
        if !taken.is_empty() && taken.iter().all(|t| *t) {
            changed = self.nzc_input("");
        }
        Some(changed)
    }

    /// One option typed at SoftTransform's prompt, and whether its value was taken.
    fn soft_transform_option(&mut self, text: &str) -> (Changed, bool) {
        let Some(r) = self.nzc.as_mut() else {
            return (Changed::default(), false);
        };
        let before = r.proto.clone();
        let (mut step, event) = r
            .proto
            .feed_text_with_option_event(text, &Context::default());
        let mut taken = false;
        if let Some(OptionEvent::Set(_, v)) = &event {
            match soft_transform::refused(v) {
                Some(e) => {
                    r.proto = before;
                    step.message = Some(e);
                }
                None => taken = true,
            }
        }
        (self.nzc_step(step), taken)
    }

    pub(super) fn nzc_step_kind(&self) -> Option<StepKind> {
        let r = self.nzc.as_ref()?;
        if r.proto.has_pending_option() {
            return None;
        }
        r.proto.current_kind()
    }

    fn nzc_step(&mut self, step: Step) -> Changed {
        if step.clear_selection {
            self.scene.selected.clear();
        }
        match step.next {
            Next::Execute => self.nzc_execute(),
            Next::Finish | Next::Done => self.nzc_end(step.message, false),
            Next::Continue => {
                if let Some(m) = step.message.filter(|m| !m.is_empty()) {
                    self.hud.cmd.message(m);
                }
                self.nzc_ask();
                quiet()
            }
        }
    }

    pub(super) fn nzc_input(&mut self, line: &str) -> Changed {
        let selection = self.nzc_ctx_selection();
        let ctx = Context {
            selection: &selection,
            ..Default::default()
        };
        let Some(r) = self.nzc.as_mut() else {
            return Changed::default();
        };
        let text = line.trim();
        // The setting commands: Enter keeps the state (`_NewValueMixin._feed`).
        if r.proto.steps().is_empty() {
            if text.is_empty() && !r.proto.has_pending_option() {
                if r.kind == Kind::CullControlPolygon {
                    return self.nzc_setting(Kind::CullControlPolygon, "Toggle");
                }
                if r.kind == Kind::SoftTransform {
                    self.soft.take_from(&r.proto);
                    let said = format!("{}.", self.soft.state());
                    return self.nzc_end(Some(said), false);
                }
                return self.nzc_end(None, false);
            }
            if r.kind == Kind::SoftTransform {
                return self.soft_transform_option(line).0;
            }
            let (step, event) = r.proto.feed_text_with_option_event(line, &ctx);
            if let Some(OptionEvent::Mode(option)) = event {
                let kind = r.kind;
                return self.nzc_setting(kind, &option);
            }
            return self.nzc_step(step);
        }
        // OneLayerOn's Select: bare, the last prompt becomes an object pick; with a
        // value, it names the layer's object and Enter runs (`_LayerByNameOrObject`).
        if r.kind == Kind::OneLayerOn && !r.proto.has_pending_option() {
            if text.is_empty() && r.picked.is_some() {
                return self.nzc_execute();
            }
            if r.proto.peek_option(line, &ctx) == Some("Select") && !text.contains('=') {
                r.picked = None;
                r.proto.replace_steps_from(
                    0,
                    vec![(
                        "Select object on the layer to keep on:".into(),
                        StepKind::Objects,
                    )],
                );
                self.hud
                    .cmd
                    .message("OneLayerOn: pick an object on the layer".to_string());
                self.nzc_ask();
                return quiet();
            }
        }
        if r.kind == Kind::IgesExport && text.is_empty() && !r.proto.has_pending_option() {
            return match self.iges_choose() {
                Ok(Some(path)) => {
                    let m = self.iges_write(&path);
                    let m = m.unwrap_or_else(|e| format!("{}: {e}", iges_export::NAME));
                    self.nzc_end(Some(m), false)
                }
                Ok(None) => self.nzc_cancel(),
                Err(e) => {
                    self.hud.cmd.message(format!("{}: {e}", iges_export::NAME));
                    self.nzc_ask();
                    quiet()
                }
            };
        }
        let (mut step, event) = r.proto.feed_text_with_option_event(line, &ctx);
        match event {
            Some(OptionEvent::Set(o, v)) if r.kind == Kind::IgesExport => {
                let mut r = self.nzc.take().expect("running");
                if let Some(refused) = self.iges_option_set(&mut r.proto, &o, &v) {
                    step.message = Some(refused);
                }
                self.nzc = Some(r);
                self.nzc_step(step)
            }
            Some(OptionEvent::Set(o, Value::Text(v)))
                if r.kind == Kind::OneLayerOn && o == "Select" =>
            {
                let v = v.trim().to_string();
                r.picked = Some(v.clone());
                self.hud
                    .cmd
                    .message(format!("OneLayerOn: the layer of {v} (press Enter)"));
                self.nzc_ask();
                quiet()
            }
            Some(OptionEvent::Set(o, Value::Text(v)))
                if r.kind == Kind::SetUserText && o == "AttachTo" && v == "Object" =>
            {
                // Qualified on Linux (`_OBJECT_USER_TEXT_QUALIFIED`): no refusal here.
                self.nzc_step(step)
            }
            _ => self.nzc_step(step),
        }
    }

    pub(super) fn nzc_click(&mut self, x: f64, y: f64) -> Changed {
        match self.nzc_step_kind() {
            Some(StepKind::Objects | StepKind::ObjectsMulti) => {
                let Some(k) = self.pick_object(x, y) else {
                    return Changed::default();
                };
                if !self.scene.selected.contains(&k) {
                    self.scene.selected.push(k);
                    self.scene.selected.sort_unstable();
                }
                let name = self.scene.doc.objects[k as usize].id_string();
                let selection = self.nzc_ctx_selection();
                let ctx = Context {
                    selection: &selection,
                    ..Default::default()
                };
                let r = self.nzc.as_mut().expect("running");
                let multi = r.proto.current_kind() == Some(StepKind::ObjectsMulti);
                let step = if multi {
                    // A click adds to the set; Enter confirms it.
                    r.proto.extend_pending_multi(&[name]);
                    Step {
                        message: None,
                        next: Next::Continue,
                        clear_selection: false,
                    }
                } else {
                    r.proto.feed_text(&name, &ctx)
                };
                let mut c = self.nzc_step(step);
                c.upload = true;
                c
            }
            _ => Changed::default(),
        }
    }

    fn nzc_setting(&mut self, kind: Kind, option: &str) -> Changed {
        let pick = |cur: bool| match option {
            "On" | "Enable" => true,
            "Off" | "Disable" => false,
            _ => !cur,
        };
        let msg = match kind {
            Kind::SetSnap | Kind::SetOrtho | Kind::SetPlanar => {
                let key = match kind {
                    Kind::SetSnap => "grid_snap",
                    Kind::SetOrtho => "ortho",
                    _ => "planar",
                };
                let want = pick(self.hud.flag(key));
                if self.hud.flag(key) != want {
                    self.hud.toggle(key);
                }
                // MEASURED (R7 SetOrtho): silent.
                (kind == Kind::SetSnap)
                    .then(|| format!("Grid snap is {}.", if want { "on" } else { "off" }))
            }
            Kind::ProjectOsnap => {
                self.osnap.project = pick(self.osnap.project);
                Some(format!(
                    "Osnap projection is {}.",
                    if self.osnap.project {
                        "enabled"
                    } else {
                        "disabled"
                    }
                ))
            }
            Kind::CullControlPolygon => {
                self.cull.on = pick(self.cull.on);
                Some(format!("{}.", self.cull.state()))
            }
            _ => {
                self.osnap.snap_to_locked = pick(self.osnap.snap_to_locked);
                Some(format!(
                    "Snapping to locked objects is now {}.",
                    if self.osnap.snap_to_locked {
                        "enabled"
                    } else {
                        "disabled"
                    }
                ))
            }
        };
        self.save_prefs_quietly();
        self.nzc_end(msg, false)
    }

    fn nzc_execute(&mut self) -> Changed {
        let Some(r) = self.nzc.as_ref() else {
            return Changed::default();
        };
        let (name, kind) = (r.name, r.kind);
        let p = r.proto.clone();
        let picked = r.picked.clone();
        let result: Result<(String, bool), String> = match kind {
            Kind::Rename => self.nzc_rename(&text_arg(&p, 0), &text_arg(&p, 1)),
            Kind::SetUserText => {
                let object =
                    matches!(p.option_value("AttachTo"), Some(Value::Text(v)) if v == "Object");
                self.nzc_set_user_text(&text_arg(&p, 0), &text_arg(&p, 1), &text_arg(&p, 2), object)
            }
            Kind::SetDocumentUserText => {
                self.nzc_set_document_text(&text_arg(&p, 0), &text_arg(&p, 1))
            }
            Kind::OptionsImport => Ok((self.nzc_options_import(&text_arg(&p, 0)), false)),
            Kind::OptionsExport => Ok((self.nzc_options_export(&text_arg(&p, 0)), false)),
            Kind::IgesExport => self
                .iges_write_typed(&text_arg(&p, 0))
                .map(|m| (m, false))
                .map_err(|e| format!("{name}: {e}")),
            Kind::ShowSelected | Kind::UnlockSelected => {
                let ids: Vec<hd::Id> = names_arg(&p, 0)
                    .iter()
                    .filter_map(|n| self.nzc_resolve(n))
                    .collect();
                self.nzc = None;
                self.nzc_mode_display(None);
                return match self.nzc_mode_plan(kind, mp::MODE_PLAN_CONFIRM, &ids) {
                    Ok(Some(c)) => c,
                    Ok(None) => self.nzc_end(None, false),
                    Err(e) => self.nzc_end(Some(format!("{name}: {e}")), false),
                };
            }
            Kind::SetLayerToObject | Kind::OneLayerOff => {
                let obj = text_arg(&p, 0);
                self.nzc_layer(kind, Some(&obj), None)
            }
            Kind::OneLayerOn => {
                let picking = p.current_kind().is_none()
                    && p.steps().first().map(|s| s.1) == Some(StepKind::Objects);
                if picking {
                    let obj = text_arg(&p, 0);
                    self.nzc_layer(kind, Some(&obj), None)
                } else if let Some(obj) = picked.filter(|_| p.args.is_empty()) {
                    self.nzc_layer(kind, Some(&obj), None)
                } else {
                    let t = text_arg(&p, 0);
                    self.nzc_layer(kind, None, Some(&t))
                }
            }
            Kind::SelLayerNumber => {
                let t = text_arg(&p, 0);
                self.nzc_layer(kind, None, Some(&t))
            }
            Kind::SetSnap
            | Kind::SetOrtho
            | Kind::SetPlanar
            | Kind::ProjectOsnap
            | Kind::SnapToLocked
            | Kind::CullControlPolygon
            | Kind::SoftTransform => Ok((String::new(), false)),
        };
        match result {
            Ok((msg, changed)) => {
                if changed {
                    let all = self.history.refresh_all(&mut self.scene.doc);
                    let ids = self.scene.selected_ids();
                    self.scene.rebuild();
                    self.scene.reselect(&ids);
                    if let Err(e) = all {
                        self.hud.cmd.message(format!("{name}: {e}"));
                    }
                }
                self.nzc_end(Some(msg), changed)
            }
            Err(e) => self.nzc_end(Some(e), false),
        }
    }

    /// `RenameCmd.execute`.
    fn nzc_rename(&mut self, name: &str, new: &str) -> Result<(String, bool), String> {
        let new = new.trim();
        if name.is_empty() {
            return Ok(("Rename: select an object to rename".into(), false));
        }
        let Some(id) = self.nzc_resolve(name) else {
            return Ok((format!("Rename: no object named {}", repr(name)), false));
        };
        if new.is_empty() {
            return Ok(("Rename: no new name given".into(), false));
        }
        let shown = self.label_of(id);
        let a = self.history.authority.as_mut().ok_or("no document")?;
        if a.doc
            .objects()
            .any(|o| o.id != id && o.attributes.name.to_lowercase() == new.to_lowercase())
        {
            return Ok((
                format!(
                    "Rename: refused -- an object is already named {} (names must be unique)",
                    repr(new)
                ),
                false,
            ));
        }
        a.step("Rename", |t| t.set_object_name(id, new))?;
        Ok((format!("Renamed {shown} to {new}"), true))
    }

    /// `SetUserTextCmd.execute` (Attributes) and `_execute_object_attach` (Object).
    fn nzc_set_user_text(
        &mut self,
        name: &str,
        key: &str,
        value: &str,
        object: bool,
    ) -> Result<(String, bool), String> {
        use narwhal_pure_core::user_text_policy as up;
        let id = self.nzc_resolve(name);
        let shown = id
            .map(|i| self.label_of(i))
            .unwrap_or_else(|| name.to_string());
        let removing = value == "\"\"";
        let new = if removing { "" } else { value };
        let a = self.history.authority.as_mut().ok_or("no document")?;
        if !object {
            let Some(id) = id else {
                return Ok((
                    format!("SetUserText: no object named {}", repr(name)),
                    false,
                ));
            };
            if key.is_empty() {
                return Ok(("SetUserText: a key is required".into(), false));
            }
            let o = a.doc.object(id).ok_or("no such object")?;
            let old = o
                .attributes
                .user_strings
                .iter()
                .find(|(k, _)| hd::same_text_key(k, key));
            let unchanged = match old {
                Some((k, v)) => !removing && k == key && v == new,
                None => new.is_empty(),
            };
            if unchanged {
                return Ok((format!("SetUserText: {} is unchanged", repr(key)), false));
            }
            let value = (!new.is_empty()).then_some(new);
            a.step("SetUserText", |t| t.set_object_user_text(id, key, value))?;
            return Ok((
                if removing {
                    format!("SetUserText: removed {} from {shown}", repr(key))
                } else {
                    format!("SetUserText: set {} on {shown}", repr(key))
                },
                true,
            ));
        }
        // AttachTo=Object: the geometry's own user text, under the shared policy.
        let o = id.and_then(|i| a.doc.object(i)).cloned();
        let old = o.as_ref().and_then(|o| {
            let strings = &o.geometry.user_strings;
            strings.iter().find(|(k, _)| hd::same_text_key(k, key))
        });
        let locked = o.as_ref().is_some_and(|o| {
            o.attributes.mode == 2 || crate::authority::layer_locked(&a.doc, o.attributes.layer)
        });
        let proxy_only = o
            .as_ref()
            .is_some_and(|o| o.geometry.user_string(hd::DOCUMENT_FORM_KEY) == Some("triangulated"));
        let mut flags = up::FLAG_SDK_QUALIFIED;
        let set = |f: &mut u32, on: bool, bit: u32| {
            if on {
                *f |= bit
            }
        };
        set(&mut flags, o.is_some(), up::FLAG_OBJECT_FOUND);
        set(&mut flags, locked, up::FLAG_OBJECT_LOCKED);
        set(&mut flags, proxy_only, up::FLAG_PROXY_ONLY);
        set(&mut flags, removing, up::FLAG_REMOVING);
        set(
            &mut flags,
            old.is_some_and(|(_, v)| !v.is_empty()),
            up::FLAG_HAS_EXISTING,
        );
        set(
            &mut flags,
            match old {
                Some((k, v)) => !removing && k == key && v == new,
                None => new.is_empty(),
            },
            up::FLAG_SAME_VALUE,
        );
        let decision = up::qualify_write(up::ATTACH_OBJECT, flags, key)
            .map_err(|_| "SetUserText: refused by native metadata policy (-1)".to_string())?;
        let refusal = match decision {
            up::DECISION_ALLOW_SET | up::DECISION_ALLOW_REMOVE => None,
            up::DECISION_NOOP_UNCHANGED => {
                return Ok((format!("SetUserText: {} is unchanged", repr(key)), false))
            }
            up::DECISION_REFUSE_MISSING_OBJECT => {
                Some(format!("SetUserText: no object named {}", repr(name)))
            }
            up::DECISION_REFUSE_LOCKED_OBJECT => {
                Some(format!("SetUserText: object {} is locked", repr(name)))
            }
            up::DECISION_REFUSE_EMPTY_KEY => Some("SetUserText: a key is required".into()),
            up::DECISION_REFUSE_NUL_KEY => {
                Some("SetUserText: key cannot contain a NUL byte".into())
            }
            up::DECISION_REFUSE_WHITESPACE_KEY => {
                Some("SetUserText: a non-whitespace key is required".into())
            }
            up::DECISION_REFUSE_RESERVED_RECIPE_KEY => Some(format!(
                "SetUserText: {} is reserved for internal construction recipe metadata",
                repr(key)
            )),
            up::DECISION_REFUSE_RESERVED_MASTER_KEY => Some(format!(
                "SetUserText: {} is reserved for internal kernel master metadata",
                repr(key)
            )),
            up::DECISION_REFUSE_RESERVED_IDENTITY_KEY => Some(format!(
                "SetUserText: {} is reserved for internal object identity metadata",
                repr(key)
            )),
            up::DECISION_REFUSE_PROXY_ONLY => Some(format!(
                "SetUserText: {} has a display proxy or analytic master; mutating proxy \
                 user text alone is refused",
                repr(name)
            )),
            up::DECISION_REFUSE_SDK_UNQUALIFIED => Some(
                "SetUserText: AttachTo=Object is not implemented yet (geometry metadata SDK \
                 probes unqualified)"
                    .into(),
            ),
            up::DECISION_REFUSE_INVALID_ATTACH_TARGET => {
                Some("SetUserText: invalid AttachTo target".into())
            }
            d => Some(format!(
                "SetUserText: refused by native metadata policy ({d})"
            )),
        };
        if let Some(r) = refusal {
            return Ok((r, false));
        }
        let mut o = o.expect("found");
        o.geometry
            .user_strings
            .retain(|(k, _)| !hd::same_text_key(k, key));
        if !removing {
            o.geometry
                .user_strings
                .push((key.to_string(), new.to_string()));
        }
        a.step("SetUserText", |t| t.replace_object(o))?;
        Ok((
            if removing {
                format!("SetUserText: removed {} from {shown} geometry", repr(key))
            } else {
                format!("SetUserText: set {} on {shown} geometry", repr(key))
            },
            true,
        ))
    }

    /// `SetDocumentUserTextCmd.execute`.
    fn nzc_set_document_text(&mut self, key: &str, value: &str) -> Result<(String, bool), String> {
        if key.is_empty() {
            return Ok(("SetDocumentUserText: a key is required".into(), false));
        }
        let removing = value == "\"\"";
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let old = a
            .doc
            .document_user_text()
            .into_iter()
            .find(|(k, _)| hd::same_text_key(k, key));
        let unchanged = match old {
            Some((k, v)) => !removing && k == key && v == value,
            None => removing,
        };
        if unchanged {
            return Ok((
                format!("SetDocumentUserText: {} is unchanged", repr(key)),
                false,
            ));
        }
        let v = (!removing).then_some(value);
        a.step("SetDocumentUserText", |t| t.set_document_user_text(key, v))?;
        Ok((
            format!(
                "SetDocumentUserText: {} {}",
                if removing { "removed" } else { "set" },
                repr(key)
            ),
            true,
        ))
    }

    /// `OptionsImportCmd.execute` + `AliasTable.import_text` (atomic).
    fn nzc_options_import(&mut self, text: &str) -> String {
        use narwhal_command_core::catalog::CatalogError as E;
        let path = user_path(text);
        let shown = path.display();
        let body = match std::fs::read_to_string(&path) {
            Ok(b) => b,
            Err(e) => {
                return format!(
                    "Alias scope: could not import {shown}: {e}; no aliases changed; other \
                     reference application options are not imported"
                )
            }
        };
        let mut table = self.runner.catalog().clone();
        let (mut imported, mut errors, mut collisions) = (0usize, Vec::new(), Vec::new());
        for (number, raw) in body.lines().enumerate().map(|(i, l)| (i + 1, l)) {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((name, macro_text)) = raw.split_once('=') else {
                errors.push(format!("line {number}: expected alias=macro"));
                continue;
            };
            let (name, macro_text) = (name.trim(), macro_text.trim());
            match table.add_alias(name, macro_text) {
                Ok(_) => imported += 1,
                Err(E::AliasCollision(_)) => {
                    collisions.push(format!("line {number}: alias collision: {}", repr(name)))
                }
                Err(E::MalformedAliasName(_)) => errors.push(format!(
                    "line {number}: malformed alias name: {}",
                    repr(name)
                )),
                Err(E::MalformedMacro(_)) => errors.push(format!(
                    "line {number}: malformed macro for alias {}: {}",
                    repr(name),
                    repr(macro_text)
                )),
            }
        }
        if !errors.is_empty() || !collisions.is_empty() {
            errors.extend(collisions);
            return format!(
                "Alias scope: import refused for {shown}: {}; no aliases changed; other \
                 reference application options are not imported",
                errors.join("; ")
            );
        }
        self.runner.set_catalog(table);
        format!(
            "Alias scope: imported {imported} alias(es) from {shown}; other reference \
             application options are not imported"
        )
    }

    /// `OptionsExportCmd.execute` + `AliasTable.export_text` (sorted by casefold name).
    fn nzc_options_export(&mut self, text: &str) -> String {
        let path = user_path(text);
        let shown = path.display();
        let mut aliases: Vec<_> = self.runner.catalog().aliases().to_vec();
        aliases.sort_by_key(|a| a.name.to_lowercase());
        let body: String = aliases
            .iter()
            .map(|a| format!("{}={}\n", a.name, a.macro_text))
            .collect();
        match std::fs::write(&path, body) {
            Ok(()) => format!(
                "Alias scope: exported {} alias(es) to {shown}; other reference application \
                 options are not exported",
                aliases.len()
            ),
            Err(e) => format!(
                "Alias scope: could not export {shown}: {e}; other reference application \
                 options are not exported"
            ),
        }
    }

    /// The display while ShowSelected / UnlockSelected asks for objects (`Some`), or the
    /// normal display again (`None`). DOCS (reference help ShowSelected: "All hidden
    /// objects temporarily display and normally visible objects are hidden"; UnlockSelected:
    /// select the locked objects to unlock): ShowSelected draws only the hidden objects, and
    /// UnlockSelected lets locked objects be picked, so both can be clicked.
    fn nzc_mode_display(&mut self, prompt: Option<Kind>) {
        let Some(a) = self.history.authority.as_ref() else {
            return;
        };
        let shown = match prompt {
            Some(Kind::ShowSelected) => {
                crate::authority::display_cache_swapped(&a.doc, a.page, true)
            }
            _ => crate::authority::display_cache_of(&a.doc, a.page),
        };
        let Ok(mut shown) = shown else {
            return;
        };
        if prompt == Some(Kind::UnlockSelected) {
            // Layer-locked objects stay unpickable: UnlockSelected does not unlock layers.
            shown.locked.retain(|id| {
                a.doc
                    .object(hd::Id(*id))
                    .is_none_or(|o| o.attributes.mode != hd::MODE_LOCKED)
            });
        }
        self.scene.selected.clear();
        self.scene.doc = shown;
        self.scene.rebuild();
    }

    /// ShowSelected / UnlockSelected through `mode_plan::decide`: `Ok(None)` opens the
    /// prompt; `Ok(Some(_))` is the finished command.
    fn nzc_mode_plan(
        &mut self,
        kind: Kind,
        phase: u32,
        targets: &[hd::Id],
    ) -> Result<Option<Changed>, String> {
        let (op, title) = if kind == Kind::ShowSelected {
            (mp::MODE_PLAN_SHOW_SELECTED, "ShowSelected")
        } else {
            (mp::MODE_PLAN_UNLOCK_SELECTED, "UnlockSelected")
        };
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let ids: Vec<hd::Id> = a.doc.object_ids().to_vec();
        let modes: Vec<u8> = ids
            .iter()
            .map(|i| a.doc.object(*i).map_or(0, |o| o.attributes.mode))
            .collect();
        let rows: Vec<u32> = targets
            .iter()
            .filter_map(|t| ids.iter().position(|i| i == t).map(|r| r as u32))
            .collect();
        match mp::decide(op, phase, &modes, &rows)? {
            mp::ModeDecision::Prompt => Ok(None),
            mp::ModeDecision::NoChange { message } => {
                self.nzc = None;
                Ok(Some(self.nzc_end(Some(message), false)))
            }
            mp::ModeDecision::Ready {
                new_modes, message, ..
            } => {
                let map: Vec<(hd::Id, u8)> = ids.into_iter().zip(new_modes).collect();
                a.set_mode_map(&map, title)?;
                let all = self.history.refresh_all(&mut self.scene.doc);
                self.scene.rebuild();
                self.nzc = None;
                if let Err(e) = all {
                    self.hud.cmd.message(format!("{title}: {e}"));
                }
                Ok(Some(self.nzc_end(Some(message), true)))
            }
        }
    }

    /// The layer commands through `layer_commands::plan`, applied as ONE Undo record
    /// (none when the plan changes nothing; SelLayerNumber only selects).
    fn nzc_layer(
        &mut self,
        kind: Kind,
        picked: Option<&str>,
        typed: Option<&str>,
    ) -> Result<(String, bool), String> {
        let (op, title) = match kind {
            Kind::SetLayerToObject => (lc::OP_SET_LAYER_TO_OBJECT, "SetLayerToObject"),
            Kind::OneLayerOff => (lc::OP_ONE_LAYER_OFF, "OneLayerOff"),
            Kind::OneLayerOn => (lc::OP_ONE_LAYER_ON, "OneLayerOn"),
            _ => (lc::OP_SEL_LAYER_NUMBER, "SelLayerNumber"),
        };
        let picked_id = picked.and_then(|n| self.nzc_resolve(n));
        if picked.is_some() && picked_id.is_none() {
            return Ok((
                format!("{title}: no object named {}", repr(picked.unwrap_or(""))),
                false,
            ));
        }
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let table: Vec<hd::Layer> = a.doc.layers().to_vec();
        let index = |id: hd::Id| table.iter().position(|l| l.id == id);
        let layers: Vec<lc::Layer> = table
            .iter()
            .map(|l| lc::Layer {
                name: l.name.clone(),
                parent: index(l.parent),
                on: l.visible,
                locked: l.locked,
            })
            .collect();
        let ids: Vec<hd::Id> = a.doc.object_ids().to_vec();
        let objects: Vec<lc::Object> = ids
            .iter()
            .filter_map(|i| a.doc.object(*i))
            .map(|o| lc::Object {
                layer: index(o.attributes.layer).unwrap_or(0),
                hidden: o.attributes.mode == 1,
                locked: o.attributes.mode == 2,
                chosen: false,
                picked: Some(o.id) == picked_id,
            })
            .collect();
        let current = a.layer().ok().and_then(index).unwrap_or(0);
        let plan = match lc::plan(&lc::Request {
            op,
            options: 0,
            current,
            layers: &layers,
            objects: &objects,
            typed,
        }) {
            Ok(p) => p,
            Err(r) => return Ok((r.line, false)),
        };
        let changes = plan.changes();
        if changes {
            let vis: Vec<hd::Layer> = plan
                .visibility
                .iter()
                .map(|&(i, on)| {
                    let mut l = table[i].clone();
                    l.visible = on;
                    l
                })
                .collect();
            let cur = match plan.current {
                Some(lc::Target::Existing(i)) => Some(table[i].id),
                _ => None,
            };
            a.step(title, |t| {
                // The current layer first: the layer turned off may have been current.
                if let Some(c) = cur {
                    t.set_current_layer(c)?;
                }
                for l in vis {
                    t.set_layer(l)?;
                }
                Ok(())
            })?;
        }
        if !plan.select.is_empty() || op == lc::OP_SEL_LAYER_NUMBER {
            let chosen: Vec<[u8; 16]> = plan.select.iter().map(|&r| ids[r].0).collect();
            self.scene.selected = self
                .scene
                .doc
                .objects
                .iter()
                .enumerate()
                .filter(|(_, o)| chosen.contains(&o.id))
                .map(|(k, _)| k as u32)
                .collect();
        }
        Ok((plan.message, changes))
    }

    /// `SelectCmd`: "Select objects:" -- each word (All, None or an object name) is
    /// answered by the selection policy; Enter ends. Not an Undo step.
    fn select_begin(&mut self) -> Changed {
        self.hud.cmd.set_last("Select");
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("Select: {e}"));
            return quiet();
        }
        self.scene.selected.clear();
        self.selecting = true;
        self.sync();
        self.hud.cmd.message("Select objects:".to_string());
        quiet()
    }

    pub(super) fn select_input(&mut self, line: &str) -> Changed {
        let word = line.trim();
        if word.is_empty() {
            self.selecting = false;
            self.sync();
            return quiet();
        }
        let c = self.selc_apply(
            narwhal_command_core::selection::SELECT_WORD,
            &[word.to_string()],
        );
        // The policy's row past the snapshot and selection is "the word as typed" (an
        // object name the host resolves, `select_by_names`): add every object of it.
        if !word.eq_ignore_ascii_case("all") && !word.eq_ignore_ascii_case("none") {
            let low = word.to_lowercase();
            let named: Vec<u32> = self.history.authority.as_ref().map_or(Vec::new(), |a| {
                self.scene
                    .doc
                    .objects
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| {
                        a.doc
                            .object(hd::Id(o.id))
                            .is_some_and(|d| d.attributes.name.to_lowercase() == low)
                    })
                    .map(|(k, _)| k as u32)
                    .collect()
            });
            for k in named {
                if !self.scene.selected.contains(&k) {
                    self.scene.selected.push(k);
                }
            }
            self.scene.selected.sort_unstable();
        }
        self.sync();
        self.hud.cmd.message("Select objects:".to_string());
        c
    }

    pub(super) fn select_cancel(&mut self) -> Changed {
        self.selecting = false;
        self.hud.cmd.message("Select cancelled".to_string());
        self.sync();
        quiet()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::{Geometry, NurbsCurve};

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn said(a: &App, s: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l == s)
    }

    fn add(a: &mut App, x: f64) -> hd::Id {
        a.ensure_authority().unwrap();
        let attrs = a.history.named("Curve", [None]);
        a.history.set_new_attrs(attrs, Vec::new());
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Curve(NurbsCurve {
                    order: 2,
                    knots: vec![0.0, 1.0],
                    cvs: vec![x, 0.0, 0.0, 1.0, x, 1.0, 0.0, 1.0],
                    rational: false,
                }),
            )
            .unwrap();
        a.scene.rebuild();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    fn undo_count(a: &App) -> usize {
        doc(a).undo_count()
    }

    fn name_of(a: &App, id: hd::Id) -> String {
        doc(a).object(id).unwrap().attributes.name.clone()
    }

    #[test]
    fn every_command_is_host_run_and_not_refused() {
        for n in names() {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            assert!(crate::commands::refusal(&n.to_lowercase()).is_none(), "{n}");
        }
    }

    #[test]
    fn setting_commands_show_state_and_set_it() {
        let mut a = app();
        let snap = a.hud.flag("grid_snap");
        typed(&mut a, "SetSnap\n");
        let state = if snap { "on" } else { "off" };
        // The prompt line (today's), not a history line.
        assert_eq!(
            a.prompt(),
            format!("Grid snap is {state}. New value ( On  Off  Toggle ):")
        );
        typed(&mut a, "Toggle\n");
        assert_eq!(a.hud.flag("grid_snap"), !snap);
        assert_eq!(
            last(&a),
            format!("Grid snap is {}.", if snap { "off" } else { "on" })
        );
        typed(&mut a, "SetSnap\nOn\n");
        assert!(a.hud.flag("grid_snap"));
        // Enter keeps the state.
        typed(&mut a, "SetSnap\n\n");
        assert!(a.hud.flag("grid_snap"));
        assert!(a.nzc.is_none());
        typed(&mut a, "SetOrtho\nOn\n");
        assert!(a.hud.flag("ortho"));
        typed(&mut a, "SetOrtho\nOff\n");
        assert!(!a.hud.flag("ortho"));
        typed(&mut a, "SetPlanar\n");
        let planar = a.hud.flag("planar");
        let state = if planar { "on" } else { "off" };
        assert_eq!(
            a.prompt(),
            format!("Planar is {state}. New value ( On  Off  Toggle ):")
        );
        typed(&mut a, "Toggle\n");
        assert_eq!(a.hud.flag("planar"), !planar);
        typed(&mut a, "SetPlanar\nOn\n");
        assert!(a.hud.flag("planar"));
        typed(&mut a, "SetPlanar\nOff\n");
        assert!(!a.hud.flag("planar"));
        typed(&mut a, "ProjectOsnap\nEnable\n");
        assert!(a.osnap.project);
        assert_eq!(last(&a), "Osnap projection is enabled.");
        typed(&mut a, "ProjectOsnap\n");
        assert_eq!(
            a.prompt(),
            "Osnap projection is enabled. New value ( Enable  Disable  Toggle ):"
        );
        typed(&mut a, "Disable\n");
        assert!(!a.osnap.project);
        typed(&mut a, "SnapToLocked\nToggle\n");
        assert!(a.osnap.snap_to_locked);
        assert_eq!(last(&a), "Snapping to locked objects is now enabled.");
        // The next command runs normally.
        typed(&mut a, "Point\n1,2,3\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    #[test]
    fn rename_is_one_undo_step_and_refuses_duplicates() {
        let mut a = app();
        let c1 = add(&mut a, 0.0);
        let c2 = add(&mut a, 2.0);
        let old = name_of(&a, c1);
        let other = name_of(&a, c2);
        let before = undo_count(&a);
        typed(&mut a, &format!("Rename\n{old}\nBracket\n"));
        assert_eq!(name_of(&a, c1), "Bracket");
        assert_eq!(last(&a), format!("Renamed {old} to Bracket"));
        assert_eq!(undo_count(&a), before + 1);
        typed(
            &mut a,
            &format!("Rename\nBracket\n{}\n", other.to_lowercase()),
        );
        assert_eq!(name_of(&a, c1), "Bracket");
        assert!(last(&a).starts_with("Rename: refused -- an object is already named"));
        assert_eq!(undo_count(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(name_of(&a, c1), old);
        typed(&mut a, "Rename\nNoSuch\nX\n");
        assert_eq!(last(&a), "Rename: no object named 'NoSuch'");
    }

    #[test]
    fn user_text_on_attributes_geometry_and_document() {
        let mut a = app();
        let c = add(&mut a, 0.0);
        let n = name_of(&a, c);
        let before = undo_count(&a);
        typed(&mut a, &format!("SetUserText\n{n}\nPart\nA-12\n"));
        assert_eq!(last(&a), format!("SetUserText: set 'Part' on {n}"));
        let attrs = &doc(&a).object(c).unwrap().attributes.user_strings;
        assert_eq!(attrs, &vec![("Part".to_string(), "A-12".to_string())]);
        assert_eq!(undo_count(&a), before + 1);
        typed(&mut a, &format!("SetUserText\n{n}\nPart\nA-12\n"));
        assert_eq!(last(&a), "SetUserText: 'Part' is unchanged");
        assert_eq!(undo_count(&a), before + 1);
        typed(&mut a, &format!("SetUserText\n{n}\nPart\n\"\"\n"));
        assert_eq!(last(&a), format!("SetUserText: removed 'Part' from {n}"));
        assert!(doc(&a)
            .object(c)
            .unwrap()
            .attributes
            .user_strings
            .is_empty());
        // AttachTo=Object writes the geometry's own text; reserved keys are refused.
        typed(
            &mut a,
            &format!("SetUserText\nAttachTo=Object\n{n}\nMat\nSteel\n"),
        );
        assert_eq!(last(&a), format!("SetUserText: set 'Mat' on {n} geometry"));
        assert_eq!(
            doc(&a).object(c).unwrap().geometry.user_string("Mat"),
            Some("Steel")
        );
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).object(c).unwrap().geometry.user_string("Mat"), None);
        // Document user text.
        let before = undo_count(&a);
        typed(&mut a, "SetDocumentUserText\nClient\nAcme\n");
        assert_eq!(last(&a), "SetDocumentUserText: set 'Client'");
        assert_eq!(
            doc(&a).document_user_text(),
            vec![("Client".to_string(), "Acme".to_string())]
        );
        assert_eq!(undo_count(&a), before + 1);
        typed(&mut a, "SetDocumentUserText\nClient\nAcme\n");
        assert_eq!(last(&a), "SetDocumentUserText: 'Client' is unchanged");
        typed(&mut a, "SetDocumentUserText\nClient\n\"\"\n");
        assert_eq!(last(&a), "SetDocumentUserText: removed 'Client'");
        assert!(doc(&a).document_user_text().is_empty());
    }

    #[test]
    fn user_text_commands_match_keys_without_case() {
        let mut a = app();
        let c = add(&mut a, 0.0);
        let n = name_of(&a, c);
        let targets = [
            (format!("SetUserText\n{n}"), "A"),
            (format!("SetUserText\nAttachTo=Object\n{n}"), "G"),
            ("SetDocumentUserText".into(), "D"),
        ];
        for (command, kind) in targets {
            let entries = |a: &App| -> Vec<(String, String)> {
                let all = match kind {
                    "A" => doc(a).object(c).unwrap().attributes.user_strings.clone(),
                    "G" => doc(a).object(c).unwrap().geometry.user_strings.clone(),
                    _ => doc(a).document_user_text(),
                };
                let part = |k: &str| k.eq_ignore_ascii_case("part");
                all.into_iter().filter(|(k, _)| part(k)).collect()
            };
            let one = |k: &str| vec![(k.to_string(), "1".to_string())];
            typed(&mut a, &format!("{command}\nPart\n1\n"));
            assert_eq!(entries(&a), one("Part"), "{kind}");
            // A new spelling of the key is a change, also with the old value.
            typed(&mut a, &format!("{command}\npart\n1\n"));
            assert_eq!(entries(&a), one("part"), "{kind}");
            typed(&mut a, &format!("{command}\nPART\n\"\"\n"));
            assert_eq!(entries(&a), Vec::new(), "{kind}");
        }
    }

    #[test]
    fn show_and_unlock_selected() {
        let mut a = app();
        let c1 = add(&mut a, 0.0);
        let c2 = add(&mut a, 2.0);
        let (n1, n2) = (name_of(&a, c1), name_of(&a, c2));
        typed(&mut a, "ShowSelected\n");
        assert_eq!(last(&a), "No objects are hidden.");
        a.history
            .authority
            .as_mut()
            .unwrap()
            .set_modes(&[c1, c2], 1, None, "Hide")
            .unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        let before = undo_count(&a);
        typed(&mut a, &format!("ShowSelected\n{n1}\n\n"));
        assert_eq!(doc(&a).object(c1).unwrap().attributes.mode, 0);
        assert_eq!(doc(&a).object(c2).unwrap().attributes.mode, 1);
        assert_eq!(undo_count(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).object(c1).unwrap().attributes.mode, 1);
        a.history
            .authority
            .as_mut()
            .unwrap()
            .set_modes(&[c2], 2, None, "Lock")
            .unwrap();
        typed(&mut a, &format!("UnlockSelected\n{n2}\n\n"));
        assert_eq!(doc(&a).object(c2).unwrap().attributes.mode, 0);
    }

    fn click_at(a: &mut App, p: [f64; 3]) {
        let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
        a.click(x, y);
    }

    fn shown(a: &App) -> Vec<[u8; 16]> {
        a.scene.doc.objects.iter().map(|o| o.id).collect()
    }

    /// Reference help ShowSelected: "All hidden objects temporarily display and normally
    /// visible objects are hidden" -- so a hidden object can be clicked.
    #[test]
    fn show_selected_displays_the_hidden_objects_to_click() {
        let mut a = app();
        let c1 = add(&mut a, 0.0);
        let c2 = add(&mut a, 3.0);
        let auth = a.history.authority.as_mut().unwrap();
        auth.set_modes(&[c1], 1, None, "Hide").unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        assert_eq!(shown(&a), vec![c2.0]);
        typed(&mut a, "ShowSelected\n");
        assert_eq!(shown(&a), vec![c1.0], "only the hidden object is drawn");
        // Esc restores the normal display and changes nothing.
        a.nzc_cancel();
        assert_eq!(shown(&a), vec![c2.0]);
        assert_eq!(doc(&a).object(c1).unwrap().attributes.mode, 1);
        typed(&mut a, "ShowSelected\n");
        click_at(&mut a, [0.0, 0.5, 0.0]);
        typed(&mut a, "\n");
        assert_eq!(
            doc(&a).object(c1).unwrap().attributes.mode,
            0,
            "{}",
            last(&a)
        );
        let mut both = shown(&a);
        both.sort();
        let mut want = vec![c1.0, c2.0];
        want.sort();
        assert_eq!(both, want);
    }

    /// Reference help UnlockSelected: the locked objects are selected to unlock them.
    #[test]
    fn unlock_selected_lets_locked_objects_be_clicked() {
        let mut a = app();
        let c1 = add(&mut a, 0.0);
        let _c2 = add(&mut a, 3.0);
        let auth = a.history.authority.as_mut().unwrap();
        auth.set_modes(&[c1], 2, None, "Lock").unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        typed(&mut a, "UnlockSelected\n");
        click_at(&mut a, [0.0, 0.5, 0.0]);
        typed(&mut a, "\n");
        assert_eq!(
            doc(&a).object(c1).unwrap().attributes.mode,
            0,
            "{}",
            last(&a)
        );
        assert!(!a.scene.doc.locked.contains(&c1.0));
    }

    /// Reference help HideSwap: "conceals all visible objects" -- an object on a layer
    /// that is off is not visible, so it is not hidden.
    #[test]
    fn hide_swap_leaves_objects_on_layers_that_are_off() {
        let mut a = app();
        let c1 = add(&mut a, 0.0);
        let c2 = add(&mut a, 3.0);
        let c3 = add(&mut a, 6.0);
        let auth = a.history.authority.as_mut().unwrap();
        let off = auth.new_layer(hd::Id::NIL).unwrap();
        auth.step("move", |t| t.set_object_layer(c1, off)).unwrap();
        auth.set_layer_flags(off, Some(false), None).unwrap();
        auth.set_modes(&[c2], 1, None, "Hide").unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        typed(&mut a, "HideSwap\n");
        assert_eq!(
            doc(&a).object(c1).unwrap().attributes.mode,
            0,
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).object(c2).unwrap().attributes.mode, 0);
        assert_eq!(doc(&a).object(c3).unwrap().attributes.mode, 1);
        let auth = a.history.authority.as_mut().unwrap();
        auth.set_layer_flags(off, Some(true), None).unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        assert!(shown(&a).contains(&c1.0), "visible again with its layer on");
    }

    #[test]
    fn layer_commands_follow_the_plan() {
        let mut a = app();
        let c = add(&mut a, 0.0);
        let n = name_of(&a, c);
        let auth = a.history.authority.as_mut().unwrap();
        let base = auth.layer().unwrap();
        let l2 = auth.new_layer(hd::Id::NIL).unwrap();
        let l2_name = auth.doc.layer(l2).unwrap().name.clone();
        auth.step("move", |t| t.set_object_layer(c, l2)).unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        let before = undo_count(&a);
        typed(&mut a, &format!("SetLayerToObject\n{n}\n"));
        assert_eq!(
            last(&a),
            format!("SetLayerToObject: {l2_name} is now current")
        );
        assert_eq!(doc(&a).current_layer(), l2);
        assert_eq!(undo_count(&a), before + 1);
        // OneLayerOff refuses the current layer.
        typed(&mut a, &format!("OneLayerOff\n{n}\n"));
        assert!(last(&a).contains("is the current layer and cannot be turned off"));
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).current_layer(), base);
        let before = undo_count(&a);
        typed(&mut a, &format!("OneLayerOff\n{n}\n"));
        assert_eq!(last(&a), format!("OneLayerOff: {l2_name} is off"));
        assert!(!doc(&a).layer(l2).unwrap().visible);
        assert_eq!(undo_count(&a), before + 1);
        // OneLayerOn by Select=<object>: only that layer on, and current; ONE record.
        let before = undo_count(&a);
        typed(&mut a, &format!("OneLayerOn\nSelect={n}\n\n"));
        assert_eq!(last(&a), format!("OneLayerOn: only {l2_name} is on"));
        assert!(doc(&a).layer(l2).unwrap().visible);
        assert!(!doc(&a).layer(base).unwrap().visible);
        assert_eq!(doc(&a).current_layer(), l2);
        assert_eq!(undo_count(&a), before + 1);
        let base_name = doc(&a).layer(base).unwrap().name.clone();
        typed(&mut a, &format!("OneLayerOn\n{base_name}\n"));
        assert!(doc(&a).layer(base).unwrap().visible);
        assert!(!doc(&a).layer(l2).unwrap().visible);
        typed(&mut a, &format!("OneLayerOn\n{l2_name}\n"));
        // SelLayerNumber selects without an Undo record.
        let before = undo_count(&a);
        typed(&mut a, "SelLayerNumber\n1\n");
        assert_eq!(
            last(&a),
            format!("SelLayerNumber: 1 object selected on {l2_name}")
        );
        assert_eq!(a.scene.selected.len(), 1);
        assert_eq!(undo_count(&a), before);
        typed(&mut a, "SelLayerNumber\n9\n");
        assert!(last(&a).starts_with("SelLayerNumber: there is no layer number 9"));
    }

    #[test]
    fn select_all_none_and_names() {
        let mut a = app();
        let c1 = add(&mut a, 0.0);
        add(&mut a, 2.0);
        let n1 = name_of(&a, c1);
        typed(&mut a, "Select\nAll\n");
        assert_eq!(a.scene.selected.len(), 2);
        typed(&mut a, "None\n");
        assert!(a.scene.selected.is_empty());
        typed(&mut a, &format!("{n1}\n\n"));
        assert_eq!(a.scene.selected.len(), 1);
        typed(&mut a, "Select\nNoSuchThing\n");
        assert!(said(&a, "No object named 'NoSuchThing'"), "{}", last(&a));
        typed(&mut a, "\n");
        typed(&mut a, "Point\n0,0,5\n");
        assert_eq!(a.scene.doc.objects.len(), 3);
    }

    #[test]
    fn options_export_then_import_aliases() {
        let mut a = app();
        let dir = std::env::temp_dir().join(format!("nzc-alias-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("aliases.txt");
        let n = a.runner.catalog().aliases().len();
        typed(&mut a, &format!("OptionsExport\n{}\n", out.display()));
        assert_eq!(
            last(&a),
            format!(
                "Alias scope: exported {n} alias(es) to {}; other reference application \
                 options are not exported",
                out.display()
            )
        );
        let text = std::fs::read_to_string(&out).unwrap();
        assert_eq!(text.lines().count(), n);
        // Re-importing the same table collides on every line: nothing changes.
        typed(&mut a, &format!("OptionsImport\n{}\n", out.display()));
        assert!(
            last(&a).starts_with("Alias scope: import refused for"),
            "{}",
            last(&a)
        );
        assert_eq!(a.runner.catalog().aliases().len(), n);
        let new = dir.join("new.txt");
        std::fs::write(&new, "# mine\nzz1=Line\nzz2=Circle\n").unwrap();
        typed(&mut a, &format!("OptionsImport\n{}\n", new.display()));
        assert!(
            last(&a).starts_with("Alias scope: imported 2 alias(es) from"),
            "{}",
            last(&a)
        );
        assert_eq!(a.runner.catalog().aliases().len(), n + 2);
        // A bad line refuses the whole file.
        std::fs::write(&new, "zz3=Line\nbad line\n").unwrap();
        typed(&mut a, &format!("OptionsImport\n{}\n", new.display()));
        assert!(
            last(&a).contains("line 2: expected alias=macro"),
            "{}",
            last(&a)
        );
        assert!(a.runner.catalog().resolve_alias("zz3").is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
