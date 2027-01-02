// SPDX-License-Identifier: GPL-3.0-or-later
//! Layer commands (#1303): Layer, MatchLayer, CopyToLayer and DupLayer; and the
//! user-text queries sharing this prompted session: GetUserText and
//! GetDocumentUserText (`GetUserTextCmd`, `GetDocumentUserTextCmd`: Enter at the key
//! prompt lists every row, period-prefixed keys included; not an Undo step).
//! GetUserText `AttachTo=Object` reads the text on the geometry itself (#68).
//!
//! Ported from `narwhal3d/layer_commands.py`: the same steps, options and report lines.
//! MatchLayer, CopyToLayer and DupLayer are decided by command_core's `layer_commands`
//! plan (what today's `run_layer_plan` calls); this module gathers the layer table and
//! the object rows, asks the prompts and applies the plan as ONE Undo step. Copies go
//! through host_document `duplicate_object`, so an exact solid keeps its master and its
//! recipe. A plan with no document change records nothing.
//!
//! `Layer` creates a uniquely named layer (Enter: the next free `Layer NN`, black), and
//! its options act at once: `Rename=Old->New`, `Current=<name>`, `Delete=<name>` (the
//! last layer, the current layer and a layer that holds objects are refused, as today).
use super::{App, Changed};
use narwhal_command_core::layer_commands as lc;
use narwhal_command_core::protocol::{
    Arg, Context, Descriptor, Next, OptionKind, OptionSpec, Protocol, Step, StepKind, Value,
};
use narwhal_command_core::text::repr;
use narwhal_host_document as hd;
use std::sync::Arc;

pub(super) struct Running {
    name: &'static str,
    op: u32,
    proto: Protocol,
    /// CopyToLayer `SelectObject=<name>`: the object naming the target layer.
    picked: Option<String>,
}

const OP_GET_USER_TEXT: u32 = 100;
const OP_GET_DOCUMENT_USER_TEXT: u32 = 101;
/// SetCurrentAnnotationStyle (#1786).
const OP_SET_ANNOTATION_STYLE: u32 = 102;

const NEW_NAME: &str = "Name of the new layer (Enter for the next free name):";
/// -Layer: Enter ends it, creating nothing (the Layers panel is the plain Layer).
const LAYER_NAME: &str = "Name of the new layer (Enter to end):";
const PICK_TARGET: &str = "Select object on the target layer:";

#[cfg(test)]
pub(super) fn names() -> Vec<&'static str> {
    vec![
        "Layer",
        "Properties",
        "MatchLayer",
        "CopyToLayer",
        "DupLayer",
        "GetUserText",
        "GetDocumentUserText",
        "SetCurrentAnnotationStyle",
    ]
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

fn text_opt(name: &str) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind: OptionKind::TextValue,
        default: None,
    }
}

fn toggle(name: &str) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind: OptionKind::Toggle,
        default: Some(Value::Bool(false)),
    }
}

fn protocol(
    name: &str,
    steps: &[(&str, StepKind)],
    options: Vec<OptionSpec>,
    preselect: usize,
) -> Protocol {
    Protocol::new(Arc::new(Descriptor {
        name: name.into(),
        steps: steps.iter().map(|(p, k)| (p.to_string(), *k)).collect(),
        variable_points: false,
        options,
        preselect_names: preselect,
        cancel_on_empty_set: preselect > 0,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    }))
}

fn start(word: &str) -> Option<Running> {
    use StepKind::*;
    let word = word.trim_start_matches(['_', '-']);
    let (name, op, proto) = if word.eq_ignore_ascii_case("Layer") {
        (
            "Layer",
            0,
            protocol(
                "Layer",
                &[(LAYER_NAME, Text)],
                vec![text_opt("Rename"), text_opt("Current"), text_opt("Delete")],
                0,
            ),
        )
    } else if word.eq_ignore_ascii_case("MatchLayer") {
        (
            "MatchLayer",
            lc::OP_MATCH_LAYER,
            protocol(
                "MatchLayer",
                &[
                    ("Select objects to change layer:", ObjectsMulti),
                    (PICK_TARGET, Objects),
                ],
                Vec::new(),
                1,
            ),
        )
    } else if word.eq_ignore_ascii_case("CopyToLayer") {
        (
            "CopyToLayer",
            lc::OP_COPY_TO_LAYER,
            protocol(
                "CopyToLayer",
                &[
                    ("Select objects to copy to layer:", ObjectsMulti),
                    ("Layer to copy objects to:", Text),
                ],
                vec![
                    toggle("SetCurrent"),
                    toggle("NewLayer"),
                    text_opt("SelectObject"),
                ],
                1,
            ),
        )
    } else if word.eq_ignore_ascii_case("DupLayer") {
        (
            "DupLayer",
            lc::OP_DUP_LAYER,
            protocol(
                "DupLayer",
                &[("Layer to duplicate:", Text), (NEW_NAME, Text)],
                vec![toggle("SetCurrent")],
                0,
            ),
        )
    } else if word.eq_ignore_ascii_case("GetUserText") {
        (
            "GetUserText",
            OP_GET_USER_TEXT,
            protocol(
                "GetUserText",
                &[
                    ("Select an object:", Objects),
                    ("Text key <All keys>:", Text),
                ],
                // OURS: reads what SetUserText writes, with its option and default.
                vec![OptionSpec {
                    name: "AttachTo".into(),
                    kind: OptionKind::Enum(vec!["Attributes".into(), "Object".into()]),
                    default: Some(Value::Text("Attributes".into())),
                }],
                1,
            ),
        )
    } else if word.eq_ignore_ascii_case("GetDocumentUserText") {
        (
            "GetDocumentUserText",
            OP_GET_DOCUMENT_USER_TEXT,
            protocol(
                "GetDocumentUserText",
                &[("Document text key <All document keys>:", Text)],
                Vec::new(),
                0,
            ),
        )
    } else if word.eq_ignore_ascii_case("SetCurrentAnnotationStyle") {
        (
            "SetCurrentAnnotationStyle",
            OP_SET_ANNOTATION_STYLE,
            // NEW (OURS prompt, #1786).
            protocol(
                "SetCurrentAnnotationStyle",
                &[("Annotation style name:", Text)],
                Vec::new(),
                0,
            ),
        )
    } else {
        return None;
    };
    Some(Running {
        name,
        op,
        proto,
        picked: None,
    })
}

fn text_of(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::Text(t)) => Some(t.clone()),
        _ => None,
    }
}

fn yes(p: &Protocol, name: &str) -> bool {
    matches!(p.option_value(name), Some(Value::Bool(true)))
}

impl App {
    fn layc_ctx_selection(&self) -> Vec<String> {
        self.selection_names()
    }

    /// Starts one of this module's commands by name.
    pub(super) fn layc_command(&mut self, word: &str) -> Option<Changed> {
        // Layer IS the Layers panel: typed plain it shows and focuses the panel and
        // asks nothing; the dashed -Layer is the command-line form.
        let bare = word.trim_start_matches(['_', '!']);
        if bare.eq_ignore_ascii_case("Layer") {
            self.hud.cmd.set_last("Layer");
            self.show_dock(narwhal_host_chrome::DockTab::Layers);
            self.sync();
            return Some(Changed {
                redraw: true,
                ..Default::default()
            });
        }
        // Properties IS the Properties panel (the Object Properties menu row runs it):
        // it shows and focuses the panel for the selection and asks nothing.
        if bare
            .trim_start_matches('-')
            .eq_ignore_ascii_case("Properties")
        {
            self.hud.cmd.set_last("Properties");
            self.show_dock(narwhal_host_chrome::DockTab::Properties);
            self.sync();
            return Some(Changed {
                redraw: true,
                ..Default::default()
            });
        }
        let mut run = start(word)?;
        let name = run.name;
        self.hud.cmd.set_last(name);
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        let selection = self.layc_ctx_selection();
        let ctx = Context {
            selection: &selection,
            ..Default::default()
        };
        let step = run.proto.begin(&ctx);
        self.layc = Some(run);
        Some(self.layc_step(step))
    }

    pub(super) fn layc_step_kind(&self) -> Option<StepKind> {
        self.layc.as_ref()?.proto.current_kind()
    }

    fn layc_ask(&mut self) {
        let Some(r) = &self.layc else { return };
        let text = r.proto.prompt();
        self.post_ask(text);
    }

    fn layc_end(&mut self, msg: Option<String>) -> Changed {
        self.layc = None;
        if let Some(m) = msg.filter(|m| !m.is_empty()) {
            self.hud.cmd.message(m);
        }
        self.sync();
        quiet()
    }

    pub(super) fn layc_cancel(&mut self) -> Changed {
        let name = self.layc.as_ref().map(|r| r.name).unwrap_or_default();
        self.layc_end(Some(format!("{name} cancelled")))
    }

    fn layc_step(&mut self, step: Step) -> Changed {
        if step.clear_selection {
            self.scene.selected.clear();
        }
        // Layer's options act at once (`LayerCmd.on_option_set`).
        if let Some(c) = self.layer_option_action() {
            return c;
        }
        match step.next {
            Next::Execute => self.layc_execute(),
            Next::Finish | Next::Done => self.layc_end(step.message),
            Next::Continue => {
                if let Some(m) = step.message.filter(|m| !m.is_empty()) {
                    self.hud.cmd.message(m);
                }
                self.layc_ask();
                quiet()
            }
        }
    }

    pub(super) fn layc_input(&mut self, line: &str) -> Changed {
        let selection = self.layc_ctx_selection();
        let ctx = Context {
            selection: &selection,
            ..Default::default()
        };
        let Some(r) = self.layc.as_mut() else {
            return Changed::default();
        };
        let text = line.trim();
        let kind = r.proto.current_kind();
        let pending = r.proto.has_pending_option();
        // CopyToLayer: a bare `SelectObject` turns the layer prompt into an object pick.
        if r.name == "CopyToLayer"
            && !pending
            && kind == Some(StepKind::Text)
            && !text.is_empty()
            && !text.contains('=')
            && "selectobject".starts_with(&text.to_ascii_lowercase())
            && text.len() >= 2
        {
            r.picked = None;
            r.proto
                .replace_steps_from(1, vec![(PICK_TARGET.into(), StepKind::Objects)]);
            self.hud
                .cmd
                .message("CopyToLayer: pick an object on the layer");
            self.layc_ask();
            return quiet();
        }
        // -Layer is not here: Enter at its name prompt ends it, and nothing is made.
        // Enter at a name prompt: the next free name (DupLayer's new name), or
        // CopyToLayer's `SelectObject=<name>` target.
        let enter_default = text.is_empty()
            && !pending
            && kind == Some(StepKind::Text)
            && (r.op == OP_GET_DOCUMENT_USER_TEXT
                || (r.op == OP_GET_USER_TEXT && r.proto.args.len() == 1)
                || (r.name == "DupLayer" && r.proto.args.len() == 1)
                || (r.name == "CopyToLayer" && r.picked.is_some()));
        let step = if enter_default {
            r.proto.advance_arg(Arg::Text(String::new()))
        } else {
            r.proto.feed_text(line, &ctx)
        };
        if r.name == "CopyToLayer" {
            if let Some(v) = text_of(r.proto.option_value("SelectObject")) {
                let v = v.trim().to_string();
                r.proto
                    .set_option_value("SelectObject", Value::Text(String::new()));
                if !v.is_empty() {
                    r.picked = Some(v.clone());
                    self.hud
                        .cmd
                        .message(format!("CopyToLayer: the layer of {v} (press Enter)"));
                }
            }
        }
        self.layc_step(step)
    }

    pub(super) fn layc_click(&mut self, x: f64, y: f64) -> Changed {
        if !matches!(
            self.layc_step_kind(),
            Some(StepKind::Objects | StepKind::ObjectsMulti)
        ) {
            return Changed::default();
        }
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        if self.layc_step_kind() == Some(StepKind::ObjectsMulti)
            && !self.scene.selected.contains(&k)
        {
            self.scene.selected.push(k);
            self.scene.selected.sort_unstable();
        }
        let name = self.scene.doc.objects[k as usize].id_string();
        let selection = self.layc_ctx_selection();
        let ctx = Context {
            selection: &selection,
            ..Default::default()
        };
        let r = self.layc.as_mut().expect("running");
        let step = r.proto.feed_text(&name, &ctx);
        self.layc_step(step)
    }

    /// The document object a typed or picked name means: its id or its object name.
    fn layc_object(&self, name: &str) -> Option<hd::Id> {
        let doc = &self.history.authority.as_ref()?.doc;
        let name = name.trim();
        doc.object_ids().iter().copied().find(|id| {
            id.to_uuid_string().eq_ignore_ascii_case(name)
                || doc
                    .object(*id)
                    .is_some_and(|o| !o.attributes.name.is_empty() && o.attributes.name == name)
        })
    }

    fn arg_names(p: &Protocol, index: usize) -> Vec<String> {
        match p.args.get(index) {
            Some(Arg::Names(v)) => v.clone(),
            Some(Arg::Text(t)) if !t.is_empty() => vec![t.clone()],
            _ => Vec::new(),
        }
    }

    fn arg_text(p: &Protocol, index: usize) -> String {
        match p.args.get(index) {
            Some(Arg::Text(t)) => t.clone(),
            Some(Arg::Names(v)) => v.first().cloned().unwrap_or_default(),
            _ => String::new(),
        }
    }

    fn layc_execute(&mut self) -> Changed {
        let Some(r) = self.layc.as_ref() else {
            return Changed::default();
        };
        let (name, op) = (r.name, r.op);
        if op == 0 {
            let typed = Self::arg_text(&r.proto, 0);
            let msg = self.layer_new(typed.trim());
            return self.layc_finish(msg);
        }
        if op == OP_SET_ANNOTATION_STYLE {
            let typed = Self::arg_text(&r.proto, 0);
            let msg = self.set_current_annotation_style(typed.trim());
            return self.layc_finish(msg);
        }
        if op == OP_GET_USER_TEXT || op == OP_GET_DOCUMENT_USER_TEXT {
            let lines = if op == OP_GET_USER_TEXT {
                let name = Self::arg_text(&r.proto, 0);
                let key = Self::arg_text(&r.proto, 1);
                let object = matches!(r.proto.option_value("AttachTo"),
                    Some(Value::Text(v)) if v == "Object");
                self.get_user_text(&name, &key, object)
            } else {
                let key = Self::arg_text(&r.proto, 0);
                self.get_document_user_text(&key)
            };
            for l in lines {
                self.hud.cmd.message(l);
            }
            return self.layc_end(None);
        }
        let (chosen, picked, typed, options) = match op {
            lc::OP_MATCH_LAYER => (
                Self::arg_names(&r.proto, 0),
                Self::arg_names(&r.proto, 1).into_iter().next(),
                None,
                0,
            ),
            lc::OP_COPY_TO_LAYER => {
                let picking = r.proto.steps().get(1).map(|s| s.1) == Some(StepKind::Objects);
                let last = Self::arg_text(&r.proto, 1);
                let picked = if picking {
                    Some(last.clone())
                } else {
                    r.picked.clone()
                };
                let typed = (!picking && !last.trim().is_empty()).then_some(last);
                let bits = u32::from(yes(&r.proto, "SetCurrent")) * lc::SET_CURRENT
                    + u32::from(yes(&r.proto, "NewLayer")) * lc::NEW_LAYER;
                (Self::arg_names(&r.proto, 0), picked, typed, bits)
            }
            _ => {
                let a = Self::arg_text(&r.proto, 0);
                let b = Self::arg_text(&r.proto, 1);
                (
                    Vec::new(),
                    None,
                    Some(format!("{a}\n{b}")),
                    u32::from(yes(&r.proto, "SetCurrent")) * lc::SET_CURRENT,
                )
            }
        };
        let chosen: Vec<hd::Id> = chosen.iter().filter_map(|n| self.layc_object(n)).collect();
        let picked = picked.and_then(|n| self.layc_object(&n));
        match self.layer_plan_apply(name, op, options, &chosen, picked, typed.as_deref()) {
            Ok(msg) => self.layc_finish(msg),
            Err((msg, true)) => {
                // A correctable last answer: ask it again (`_NativeLayerCmd.execute`).
                if let Some(r) = self.layc.as_mut() {
                    r.proto.retract();
                }
                self.hud.cmd.message(msg);
                self.layc_ask();
                quiet()
            }
            Err((msg, false)) => self.layc_finish(msg),
        }
    }

    fn layc_finish(&mut self, msg: String) -> Changed {
        self.layc = None;
        self.after_layer_edit(Ok(msg))
    }

    /// `run_layer_plan`: the rows, the plan, and the plan applied as ONE Undo step.
    fn layer_plan_apply(
        &mut self,
        name: &str,
        op: u32,
        options: u32,
        chosen: &[hd::Id],
        picked: Option<hd::Id>,
        typed: Option<&str>,
    ) -> Result<String, (String, bool)> {
        let a = self
            .history
            .authority
            .as_mut()
            .ok_or_else(|| (format!("{name}: no document"), false))?;
        let table = a.doc.layers().to_vec();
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
        let current = a.layer().ok().and_then(index).unwrap_or(0);
        let rows: Vec<hd::Id> = a
            .doc
            .object_ids()
            .iter()
            .copied()
            .filter(|id| {
                a.doc
                    .object(*id)
                    .is_some_and(|o| o.attributes.mode != hd::MODE_BLOCK_MEMBER)
            })
            .collect();
        let objects: Vec<lc::Object> = rows
            .iter()
            .map(|id| {
                let at = &a.doc.object(*id).expect("listed").attributes;
                lc::Object {
                    layer: index(at.layer).unwrap_or(0),
                    hidden: at.mode == hd::MODE_HIDDEN,
                    locked: at.mode == hd::MODE_LOCKED,
                    chosen: chosen.contains(id),
                    picked: picked == Some(*id),
                }
            })
            .collect();
        let plan = lc::plan(&lc::Request {
            op,
            options,
            current,
            layers: &layers,
            objects: &objects,
            typed,
        })
        .map_err(|r| (r.line, r.retry))?;
        if !plan.changes() {
            return Ok(plan.message);
        }
        let message = plan.message.clone();
        a.step(name, |t| {
            let mut new = None;
            if let Some((source, layer_name)) = &plan.new_layer {
                let fresh = hd::Layer {
                    id: hd::Id::new_random(),
                    name: layer_name.clone(),
                    parent: hd::Id::NIL,
                    color: [0, 0, 0, 255],
                    visible: true,
                    locked: false,
                    plot_color: None,
                    plot_weight: 0.0,
                };
                let layer = match source {
                    Some(s) => hd::Layer {
                        id: fresh.id,
                        name: fresh.name.clone(),
                        ..table[*s].clone()
                    },
                    None => fresh,
                };
                let id = t.add_layer(layer)?;
                if let Some(s) = source {
                    let lt = t.document().layer_linetype(table[*s].id).map(|l| l.id);
                    if lt.is_some() {
                        t.set_layer_linetype(id, lt)?;
                    }
                }
                new = Some(id);
            }
            let target = |l: lc::Target| match l {
                lc::Target::Existing(i) => Some(table[i].id),
                lc::Target::New => new,
            };
            for &(row, layer) in &plan.moves {
                t.set_object_layer(rows[row], table[layer].id)?;
            }
            for &(row, layer) in &plan.copies {
                let mut o = t.document().duplicate_object(rows[row])?;
                if let Some(l) = target(layer) {
                    o.attributes.layer = l;
                }
                t.add_object(o)?;
            }
            for &(i, on) in &plan.visibility {
                let mut l = table[i].clone();
                l.visible = on;
                t.set_layer(l)?;
            }
            if let Some(l) = plan.current.and_then(target) {
                t.set_current_layer(l)?;
            }
            Ok(())
        })
        .map_err(|e| (format!("{name}: {e}"), false))?;
        Ok(message)
    }

    /// `GetUserTextCmd.execute`: one key's value, or every row.
    /// With `object` the geometry's own text, where the app's internal entries (recipe,
    /// master, identity) are left out and a key is found without case, as in the file.
    fn get_user_text(&self, name: &str, key: &str, object: bool) -> Vec<String> {
        use narwhal_pure_core::user_text_policy::is_reserved_internal_key;
        let obj = self
            .layc_object(name)
            .and_then(|id| self.history.authority.as_ref()?.doc.object(id).cloned());
        let Some(o) = obj else {
            return vec![format!("GetUserText: no object named {}", repr(name))];
        };
        if object && is_reserved_internal_key(key) {
            return vec![format!(
                "GetUserText: {} is reserved for internal metadata",
                repr(key)
            )];
        }
        let mut rows = o.attributes.user_strings;
        if object {
            rows = o.geometry.user_strings;
            rows.retain(|(k, _)| !is_reserved_internal_key(k));
        }
        if !key.is_empty() {
            let value = rows
                .iter()
                .find(|(k, _)| k == key || object && hd::same_text_key(k, key))
                .map_or("None", |(_, v)| v.as_str());
            return vec![format!("GetUserText: {key} = {value}")];
        }
        if rows.is_empty() {
            return vec![format!("GetUserText: {name} has no user text")];
        }
        rows.iter().map(|(k, v)| format!("{k} = {v}")).collect()
    }

    /// `GetDocumentUserTextCmd.execute`.
    fn get_document_user_text(&self, key: &str) -> Vec<String> {
        let rows = self
            .history
            .authority
            .as_ref()
            .map(|a| a.doc.document_user_text())
            .unwrap_or_default();
        if !key.is_empty() {
            return vec![match rows.iter().find(|(k, _)| k == key) {
                Some((_, v)) => format!("GetDocumentUserText: {key} = {v}"),
                None => format!("GetDocumentUserText: {key} not found"),
            }];
        }
        if rows.is_empty() {
            return vec!["GetDocumentUserText: document has no user text".into()];
        }
        rows.iter().map(|(k, v)| format!("{k} = {v}")).collect()
    }

    /// `LayerCmd.on_option_set`: Rename / Current / Delete act at once and end Layer.
    fn layer_option_action(&mut self) -> Option<Changed> {
        let r = self.layc.as_ref()?;
        if r.name != "Layer" || r.proto.has_pending_option() {
            return None;
        }
        let rename = text_of(r.proto.option_value("Rename"));
        let current = text_of(r.proto.option_value("Current"));
        let delete = text_of(r.proto.option_value("Delete"));
        let msg = if let Some(v) = rename {
            match v.split_once("->") {
                None => "Rename: type OldName->NewName".to_string(),
                Some((old, new)) => self.layer_rename(old, new),
            }
        } else if let Some(v) = current {
            self.layer_make_current(&v)
        } else if let Some(v) = delete {
            self.layer_delete(&v)
        } else {
            return None;
        };
        Some(self.layc_finish(msg))
    }

    fn layer_named(&self, name: &str) -> Option<hd::Layer> {
        let want = name.trim().to_lowercase();
        self.history
            .authority
            .as_ref()?
            .doc
            .layers()
            .iter()
            .find(|l| l.name.to_lowercase() == want)
            .cloned()
    }

    /// `new_layer`: a unique name (Enter: the next free `Layer NN`), black.
    fn layer_new(&mut self, name: &str) -> String {
        let Some(a) = self.history.authority.as_mut() else {
            return "Layer: no document".into();
        };
        let names: Vec<String> = a
            .doc
            .layers()
            .iter()
            .map(|l| l.name.to_lowercase())
            .collect();
        let name = if name.is_empty() {
            let k = (1..)
                .find(|k| !names.contains(&format!("layer {k:02}")))
                .unwrap();
            format!("Layer {k:02}")
        } else {
            name.to_string()
        };
        if names.contains(&name.to_lowercase()) {
            return format!(
                "a layer named {} already exists (names must be unique)",
                repr(&name)
            );
        }
        let layer = hd::Layer {
            id: hd::Id::new_random(),
            name: name.clone(),
            parent: hd::Id::NIL,
            color: [0, 0, 0, 255],
            visible: true,
            locked: false,
            plot_color: None,
            plot_weight: 0.0,
        };
        let index = a.doc.layers().len();
        match a.step("Layer", |t| t.add_layer(layer)) {
            Ok(_) => format!("Created layer {} (index {index})", repr(&name)),
            Err(e) => format!("Layer: {e}"),
        }
    }

    fn layer_rename(&mut self, old: &str, new: &str) -> String {
        let new = new.trim();
        let Some(mut layer) = self.layer_named(old) else {
            return format!("there is no layer named {}", repr(old));
        };
        if new.is_empty() {
            return "the new name is empty".into();
        }
        if self.layer_named(new).is_some() && new.to_lowercase() != old.trim().to_lowercase() {
            return format!(
                "a layer named {} already exists (names must be unique)",
                repr(new)
            );
        }
        let was = std::mem::replace(&mut layer.name, new.to_string());
        let Some(a) = self.history.authority.as_mut() else {
            return "Layer: no document".into();
        };
        match a.edit_layer(layer) {
            Ok(()) => format!("Renamed layer {} to {}", repr(&was), repr(new)),
            Err(e) => format!("Layer: {e}"),
        }
    }

    /// SetCurrentAnnotationStyle: the style new texts, dimensions and leaders use, as ONE
    /// Undo step; the style already current changes nothing and records none. Existing
    /// annotations keep their style.
    fn set_current_annotation_style(&mut self, name: &str) -> String {
        let Some(id) = self.annotation_style_named(name) else {
            let names = self.annotation_style_names().join(", ");
            return format!(
                "SetCurrentAnnotationStyle: there is no annotation style named {} (styles: {names})",
                repr(name)
            );
        };
        let Some(a) = self.history.authority.as_mut() else {
            return "SetCurrentAnnotationStyle: no document".into();
        };
        let shown = a
            .doc
            .dim_styles()
            .iter()
            .find(|s| s.id == id)
            .map_or_else(String::new, |s| s.name.clone());
        if a.doc.current_dim_style() == id {
            return format!(
                "SetCurrentAnnotationStyle: {shown} is already the current annotation style"
            );
        }
        match a.step("SetCurrentAnnotationStyle", |t| t.set_current_dim_style(id)) {
            Ok(()) => format!("SetCurrentAnnotationStyle: {shown} is the current annotation style"),
            Err(e) => format!("SetCurrentAnnotationStyle: {e}"),
        }
    }

    fn layer_make_current(&mut self, name: &str) -> String {
        let Some(layer) = self.layer_named(name) else {
            return format!("there is no layer named {}", repr(name));
        };
        let Some(a) = self.history.authority.as_mut() else {
            return "Layer: no document".into();
        };
        match a.set_current_layer(layer.id) {
            Ok(()) => format!("{} is the current layer", layer.name),
            Err(e) => format!("Layer: {e}"),
        }
    }

    /// `delete_layer` / `NarwhalModel.delete_layer`: the same refusals, in that order.
    fn layer_delete(&mut self, name: &str) -> String {
        let Some(layer) = self.layer_named(name) else {
            return format!("there is no layer named {}", repr(name));
        };
        let Some(a) = self.history.authority.as_mut() else {
            return "Layer: no document".into();
        };
        if a.doc.layers().len() == 1 {
            return "the last layer cannot be deleted".into();
        }
        if a.layer().ok() == Some(layer.id) {
            return format!(
                "{} is the current layer -- make another layer current first",
                layer.name
            );
        }
        let held = a
            .doc
            .object_ids()
            .iter()
            .filter(|id| {
                a.doc
                    .object(**id)
                    .is_some_and(|o| o.attributes.layer == layer.id)
            })
            .count();
        if held > 0 {
            return format!(
                "{} has {held} object(s) on it -- delete or move them first",
                layer.name
            );
        }
        a.delete_layer(layer.id).unwrap_or_else(|e| e)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    fn steps(a: &App) -> usize {
        doc(a).undo_count()
    }

    fn layer_of(a: &App, k: usize) -> String {
        let id = hd::Id(a.scene.doc.objects[k].id);
        let l = doc(a).object(id).unwrap().attributes.layer;
        doc(a).layer(l).unwrap().name.clone()
    }

    #[test]
    fn every_command_is_host_run_and_not_refused() {
        for n in names() {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            assert!(crate::commands::refusal(&n.to_lowercase()).is_none(), "{n}");
        }
    }

    #[test]
    fn get_user_text_and_get_document_user_text() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        let id = hd::Id(a.scene.doc.objects[0].id);
        let name = a.scene.doc.objects[0].id_string();
        typed(&mut a, "GetDocumentUserText\n\n");
        assert_eq!(last(&a), "GetDocumentUserText: document has no user text");
        let au = a.history.authority.as_mut().unwrap();
        au.step("t", |t| {
            t.set_document_user_text("Maker", Some("Shop"))?;
            t.set_document_user_text(".hidden", Some("x"))?;
            t.set_object_user_text(id, "Part", Some("A1"))
        })
        .unwrap();
        let n = steps(&a);
        typed(&mut a, "GetDocumentUserText\n\n");
        let t = a.hud.cmd.transcript();
        assert_eq!(t[t.len() - 2..], ["Maker = Shop", ".hidden = x"]);
        typed(&mut a, "GetDocumentUserText\nMaker\n");
        assert_eq!(last(&a), "GetDocumentUserText: Maker = Shop");
        typed(&mut a, "GetDocumentUserText\nNope\n");
        assert_eq!(last(&a), "GetDocumentUserText: Nope not found");
        a.scene.selected = vec![0];
        typed(&mut a, "GetUserText\n");
        assert_eq!(last(&a), "Text key <All keys> ( AttachTo=Attributes ):");
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Part = A1");
        a.scene.selected.clear();
        typed(&mut a, &format!("GetUserText\n{name}\nPart\n"));
        assert_eq!(last(&a), "GetUserText: Part = A1");
        a.scene.selected.clear();
        typed(&mut a, &format!("GetUserText\n{name}\nOther\n"));
        assert_eq!(last(&a), "GetUserText: Other = None");
        assert_eq!(steps(&a), n, "queries are not Undo steps");
    }

    /// Reference help SetUserText: AttachTo=Object attaches the text to the object
    /// itself; GetUserText AttachTo=Object shows it (the attribute list does not).
    #[test]
    fn get_user_text_shows_text_attached_to_the_object() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        let name = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("SetUserText\nAttachTo=Object\n{name}\nPart\nA1\n"),
        );
        let id = hd::Id(a.scene.doc.objects[0].id);
        let o = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object(id)
            .unwrap();
        assert!(
            o.attributes.user_strings.is_empty(),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(o.geometry.user_string("Part"), Some("A1"));
        a.scene.selected.clear();
        typed(
            &mut a,
            &format!("GetUserText\nAttachTo=Object\n{name}\nPart\n"),
        );
        assert_eq!(last(&a), "GetUserText: Part = A1");
        a.scene.selected.clear();
        typed(&mut a, &format!("GetUserText\nAttachTo=Object\n{name}\n\n"));
        assert_eq!(last(&a), "Part = A1");
        a.scene.selected.clear();
        typed(&mut a, &format!("GetUserText\n{name}\n\n"));
        assert!(last(&a).ends_with("has no user text"), "{}", last(&a));
    }

    #[test]
    fn layer_menu_sublayer_select_copy_and_duplicate_rows() {
        use narwhal_ui_core::layer_popup::MenuItem as M;
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        typed(&mut a, "Line\n0,1,0\n1,1,0\n");
        a.layer_menu(1, M::NewSublayer);
        let layers = |a: &App| doc(a).layers().len();
        assert_eq!(layers(&a), 2);
        a.scene.selected = vec![1];
        a.layer_menu(2, M::ChangeObjectLayer);
        assert_eq!(layer_of(&a, 1), doc(&a).layers()[1].name);
        // Select Objects: this layer only; Select Sublayer Objects: and its sublayers.
        a.scene.selected.clear();
        a.layer_menu(1, M::SelectObjects);
        assert_eq!(a.scene.selected.len(), 1);
        a.scene.selected.clear();
        a.layer_menu(1, M::SelectSublayerObjects);
        assert_eq!(a.scene.selected.len(), 2);
        // Copy Objects to Layer: refuses an empty selection; copies as ONE Undo step.
        a.scene.selected.clear();
        let n = steps(&a);
        a.layer_menu(2, M::CopyObjectsToLayer);
        assert_eq!(last(&a), "Copy Objects to Layer: select objects first");
        assert_eq!(steps(&a), n);
        a.scene.selected = vec![0];
        let objs = |a: &App| doc(a).objects().count();
        a.layer_menu(2, M::CopyObjectsToLayer);
        assert_eq!((objs(&a), steps(&a)), (3, n + 1), "{}", last(&a));
        let sub = doc(&a).layers()[1].id;
        assert_eq!(
            doc(&a)
                .objects()
                .filter(|o| o.attributes.layer == sub)
                .count(),
            2
        );
        assert_eq!(
            layer_of(&a, 0),
            doc(&a).layers()[0].name,
            "the original stays"
        );
        assert_eq!(a.scene.selected.len(), 1, "the selection stays");
        // Duplicate Layer: attributes only; ...and Objects: its objects too.
        a.layer_menu(2, M::DuplicateLayer);
        assert_eq!((layers(&a), objs(&a), steps(&a)), (3, 3, n + 2));
        a.layer_menu(2, M::DuplicateLayerAndObjects);
        assert_eq!((layers(&a), objs(&a), steps(&a)), (4, 5, n + 3));
    }

    #[test]
    fn layer_menu_match_properties_copies_the_chosen_layers_properties() {
        use super::super::ctxmenu::Action;
        use narwhal_ui_core::layer_popup::MenuItem as M;
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        a.layer_menu(1, M::NewLayer);
        a.set_layer_color(2, [255, 0, 0]);
        let n = steps(&a);
        let (src, dst) = (doc(&a).layers()[1].clone(), doc(&a).layers()[0].clone());
        // The chooser lists every OTHER layer, under "Layer to match".
        a.open_layer_match_menu(1, [400.0, 300.0]);
        let (_, rows) = a.hud.choose_popup.clone().unwrap();
        assert_eq!(rows, vec!["^Layer to match".to_string(), src.name.clone()]);
        let acts = a.popup_actions.clone().unwrap();
        assert_eq!(acts[1], Action::LayerMatch(1, 2));
        a.popup_pick(acts, 1);
        let got = doc(&a).layers()[0].clone();
        assert_eq!(got.color, src.color, "{}", last(&a));
        assert_eq!(
            (got.plot_color, got.plot_weight),
            (src.plot_color, src.plot_weight)
        );
        assert_eq!(
            (&got.name, got.visible, got.locked),
            (&dst.name, dst.visible, dst.locked)
        );
        assert_eq!(steps(&a), n + 1, "ONE Undo step");
        assert_eq!(
            last(&a),
            format!("Layer '{}' matches '{}'", dst.name, src.name)
        );
        // Only one layer: nothing to match, and no Undo step.
        let mut b = app();
        b.open_layer_match_menu(1, [400.0, 300.0]);
        assert!(b.hud.choose_popup.is_none());
        assert_eq!(
            last(&b),
            "Match Properties: there is no other layer to match"
        );
    }

    #[test]
    fn properties_shows_the_properties_panel_and_asks_nothing() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        let n = steps(&a);
        a.hud.chrome_state.dock_tab = narwhal_host_chrome::DockTab::Layers;
        a.set_dock_open(false);
        typed(&mut a, "Properties\n");
        assert_eq!(a.prompt(), "Command:");
        assert_eq!(
            a.hud.chrome_state.dock_tab,
            narwhal_host_chrome::DockTab::Properties
        );
        assert!(a.hud.chrome_state.dock_open);
        assert_eq!(steps(&a), n, "not an Undo step");
        assert!(
            !a.hud
                .cmd
                .transcript()
                .join("\n")
                .contains("Unknown command"),
            "{}",
            a.hud.cmd.transcript().join("\n")
        );
    }

    #[test]
    fn layer_creates_renames_makes_current_and_deletes() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        let n = steps(&a);
        let layers = |a: &App| doc(a).layers().len();
        let count = layers(&a);
        // Plain Layer is the Layers panel: it shows and focuses it, and asks nothing.
        a.hud.chrome_state.dock_tab = narwhal_host_chrome::DockTab::Display;
        a.set_dock_open(false);
        typed(&mut a, "Layer\n");
        assert_eq!(a.prompt(), "Command:");
        assert_eq!(
            a.hud.chrome_state.dock_tab,
            narwhal_host_chrome::DockTab::Layers
        );
        assert!(a.hud.chrome_state.dock_open);
        assert_eq!((layers(&a), steps(&a)), (count, n), "nothing created");
        // Properties shows the Properties panel the same way (no Undo step).
        a.set_dock_open(false);
        typed(&mut a, "Properties\n");
        assert_eq!(a.prompt(), "Command:");
        assert!(!last(&a).starts_with("Unknown command"), "{}", last(&a));
        assert_eq!(
            a.hud.chrome_state.dock_tab,
            narwhal_host_chrome::DockTab::Properties,
            "{}",
            last(&a)
        );
        assert!(a.hud.chrome_state.dock_open);
        assert_eq!(steps(&a), n);
        typed(&mut a, "-Layer\n");
        assert!(
            last(&a).starts_with("Name of the new layer (Enter to end) ( Rename"),
            "{}",
            last(&a)
        );
        // A reflex Enter ends -Layer and creates nothing.
        typed(&mut a, "\n");
        assert_eq!(a.prompt(), "Command:");
        assert_eq!((layers(&a), steps(&a)), (count, n), "nothing created");
        typed(&mut a, "-Layer\nLayer 01\n");
        assert!(
            last(&a).starts_with("Created layer 'Layer 01'"),
            "{}",
            last(&a)
        );
        assert_eq!(steps(&a), n + 1, "one Undo step");
        typed(&mut a, "-Layer\nParts\n");
        assert!(
            last(&a).starts_with("Created layer 'Parts'"),
            "{}",
            last(&a)
        );
        typed(&mut a, "-Layer\nparts\n");
        assert_eq!(
            last(&a),
            "a layer named 'parts' already exists (names must be unique)"
        );
        typed(&mut a, "-Layer\nRename\nParts->Bodies\n");
        assert_eq!(last(&a), "Renamed layer 'Parts' to 'Bodies'");
        typed(&mut a, "-Layer\nCurrent\nBodies\n");
        assert_eq!(last(&a), "Bodies is the current layer");
        typed(&mut a, "-Layer\nDelete\nBodies\n");
        assert_eq!(
            last(&a),
            "Bodies is the current layer -- make another layer current first"
        );
        let first = doc(&a).layers()[0].name.clone();
        typed(&mut a, "-Layer\nCurrent\nLayer 01\n");
        typed(&mut a, &format!("-Layer\nDelete\n{first}\n"));
        assert_eq!(
            last(&a),
            format!("{first} has 1 object(s) on it -- delete or move them first")
        );
        typed(&mut a, "-Layer\nDelete\nBodies\n");
        assert_eq!(last(&a), "Deleted layer \"Bodies\"");
        assert!(a.history.undo(&mut a.scene.doc));
        assert!(doc(&a).layers().iter().any(|l| l.name == "Bodies"));
    }

    #[test]
    fn match_copy_to_and_dup_layer_keep_exact_solids_in_one_undo() {
        let mut a = app();
        typed(&mut a, "-Layer\nParts\n");
        typed(&mut a, "-Layer\nCurrent\nParts\n");
        typed(&mut a, "Line\n20,0,0\n21,0,0\n");
        let first = doc(&a).layers()[0].name.clone();
        typed(&mut a, &format!("-Layer\nCurrent\n{first}\n"));
        typed(&mut a, "Box\n0,0,0\n3,4,0\n12\n");
        let boxed = a.scene.doc.objects.len() - 1;
        let box_id = hd::Id(a.scene.doc.objects[boxed].id);
        let line = (0..a.scene.doc.objects.len())
            .find(|&k| k != boxed)
            .unwrap();
        // MatchLayer: the box onto the line's layer, ONE Undo step.
        let n = steps(&a);
        a.scene.selected = vec![boxed as u32];
        typed(&mut a, "MatchLayer\n");
        assert_eq!(last(&a), PICK_TARGET);
        let line_name = a.scene.doc.objects[line].id_string();
        typed(&mut a, &format!("{line_name}\n"));
        assert_eq!(last(&a), "MatchLayer: 1 object changed to layer Parts");
        assert_eq!(layer_of(&a, boxed), "Parts");
        assert_eq!(steps(&a), n + 1);
        // CopyToLayer NewLayer: an exact copy (same recipe) on a new layer.
        a.scene.selected = vec![boxed as u32];
        typed(&mut a, "CopyToLayer\nNewLayer\nSpare\n");
        assert_eq!(last(&a), "CopyToLayer: 1 object copied to layer Spare");
        assert_eq!(steps(&a), n + 2);
        let recipe = |id: hd::Id| {
            a.scene
                .doc
                .objects
                .iter()
                .find(|o| o.id == id.0)
                .map(|o| format!("{:?}", o.geometry))
        };
        let spare: Vec<hd::Id> = doc(&a)
            .object_ids()
            .iter()
            .copied()
            .filter(|id| {
                let l = doc(&a).object(*id).unwrap().attributes.layer;
                doc(&a).layer(l).unwrap().name == "Spare"
            })
            .collect();
        assert_eq!(spare.len(), 1);
        assert!(recipe(box_id).is_some());
        assert_eq!(
            recipe(spare[0]),
            recipe(box_id),
            "the copy is the same exact geometry"
        );
        // DupLayer: Parts with both objects, the next free name, SetCurrent.
        typed(&mut a, "DupLayer\nSetCurrent\nParts\n\n");
        assert_eq!(
            last(&a),
            "DupLayer: Parts duplicated as Parts 001 with 2 objects"
        );
        assert_eq!(steps(&a), n + 3, "layer, copies and current are one step");
        let cur = doc(&a).current_layer();
        assert_eq!(doc(&a).layer(cur).unwrap().name, "Parts 001");
        assert!(a.history.undo(&mut a.scene.doc));
        assert!(!doc(&a).layers().iter().any(|l| l.name == "Parts 001"));
        // A target inside the selection is asked again.
        a.scene.selected = vec![boxed as u32];
        let box_name = a.scene.doc.objects[boxed].id_string();
        typed(&mut a, &format!("MatchLayer\n{box_name}\n"));
        assert!(
            last(&a).starts_with("Select object on the target layer"),
            "{}",
            last(&a)
        );
    }
}
