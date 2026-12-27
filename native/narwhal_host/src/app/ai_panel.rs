// SPDX-License-Identifier: GPL-3.0-or-later
//! The AI Assistant panel's host side: applies the panel's actions, keeps the settings
//! in the preferences file (the `ai_config` / `ai_include_selection` keys the Blender
//! host uses; the API key is never stored, only the NAME of its environment variable),
//! and runs the conversation through [`crate::ai::Assistant`] against the authority
//! document. A proposed change waits for Approve; an approved batch is one Undo record.

use super::{App, Changed};
use crate::ai::{AiConfig, Assistant, Transport, PROVIDERS};
use narwhal_host_chrome::panels::ai::AiKey;
use narwhal_host_chrome::panels::dialog::DialogKey;
use narwhal_host_chrome::Action as ChromeAction;
use narwhal_host_document as hd;
use narwhal_ui_core::routing::Key;
use serde_json::{json, Value};
use std::sync::Arc;

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// The saved AI settings from the preferences file at `path` (defaults if none).
    pub(super) fn load_ai_prefs(&mut self, path: &std::path::Path) {
        let data = Value::Object(crate::prefs::read(path));
        self.ai_config = AiConfig::from_prefs(&data).unwrap_or_default();
        self.hud.chrome_state.ai.building = data
            .get("ai_build_mode")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.ai_settings_to_panel();
    }

    fn ai_settings_to_panel(&mut self) {
        let c = self.ai_config.clone();
        let p = &mut self.hud.chrome_state.ai;
        p.providers = PROVIDERS
            .iter()
            .map(|(id, label)| (id.to_string(), label.to_string()))
            .collect();
        p.provider = PROVIDERS
            .iter()
            .position(|(id, _)| *id == c.provider_id)
            .unwrap_or(0);
        p.model = c.model.clone();
        p.endpoint = c.endpoint.clone();
        p.credential_env = c.credential_env.clone();
        p.include_document = c.include_selection;
        p.allow_insecure = c.allow_insecure_remote;
        p.short_reasoning = c.short_reasoning;
        p.key_present = c.credential_configured();
    }

    /// The panel's settings become the configuration (and the preferences, if this
    /// session keeps a file). A changed configuration starts a new conversation.
    fn save_ai_settings(&mut self) -> String {
        let p = &self.hud.chrome_state.ai;
        let provider = PROVIDERS
            .get(p.provider)
            .map_or("openai_compatible", |(id, _)| *id);
        let mut c = AiConfig {
            provider_id: provider.into(),
            model: p.model.trim().into(),
            endpoint: p.endpoint.trim().into(),
            credential_env: p.credential_env.trim().into(),
            allow_insecure_remote: p.allow_insecure,
            include_selection: p.include_document,
            short_reasoning: p.short_reasoning,
        };
        if provider != self.ai_config.provider_id {
            // A new provider brings its own defaults unless the person typed others.
            if c.endpoint.is_empty() || c.endpoint == self.ai_config.endpoint {
                c.endpoint = crate::ai::default_endpoint(provider).into();
            }
            if c.credential_env.is_empty() || c.credential_env == self.ai_config.credential_env {
                c.credential_env = crate::ai::default_credential_env(provider).into();
            }
        }
        // Validate before anything changes (Python `validated_config`): the settings
        // stay open on the offending field, the saved settings untouched.
        if let Err((field, m)) = crate::ai::validate_settings(&c) {
            self.hud.chrome_state.ai.focus = Some(match field {
                "model" => narwhal_host_chrome::AiField::Model,
                "credential_env" => narwhal_host_chrome::AiField::CredentialEnv,
                _ => narwhal_host_chrome::AiField::Endpoint,
            });
            return format!("Settings not saved: {m}");
        }
        if c != self.ai_config {
            self.assistant = None;
        }
        self.ai_config = c.clone();
        self.ai_settings_to_panel();
        let Some(path) = self.prefs_path.clone() else {
            return "Settings applied (this session keeps no preferences file)".into();
        };
        let written = crate::prefs::update(&path, |d| {
            d.insert("ai_config".into(), c.to_prefs());
            d.insert("ai_include_selection".into(), c.include_selection.into());
            d.insert(
                "ai_compatible_short_reasoning".into(),
                c.short_reasoning.into(),
            );
        });
        match written {
            Ok(_) => "Settings saved".into(),
            Err(e) => format!("Settings applied but not saved: {e}"),
        }
    }

    /// An AI panel action from the chrome (None: not one).
    pub(super) fn ai_action(&mut self, a: &ChromeAction) -> Option<Changed> {
        if self.hud.chrome_state.ai.providers.is_empty() {
            self.ai_settings_to_panel();
        }
        if self.hud.chrome_state.ai.apply(a) {
            return Some(redraw());
        }
        match a {
            ChromeAction::AiSaveSettings => {
                let m = self.save_ai_settings();
                // Python ai_settings_popup.save: a successful Save closes the
                // settings; a failed one keeps them open with the error.
                if !m.contains("not saved") && !m.starts_with("Settings not saved") {
                    self.hud.chrome_state.ai.settings_open = false;
                    self.hud.chrome_state.ai.focus = None;
                }
                self.hud.chrome_state.ai.status = m;
                Some(redraw())
            }
            ChromeAction::AiCancelSettings | ChromeAction::AiToggleSettings => {
                // Python ai_settings_popup: Cancel and Close discard the draft; the
                // saved settings (and the preferences file) are untouched.
                self.ai_settings_to_panel();
                self.hud.chrome_state.ai.settings_open = false;
                self.hud.chrome_state.ai.focus = None;
                Some(redraw())
            }
            // While a turn is in flight the Send button reads Cancel (Python
            // `send_is_cancel`).
            ChromeAction::AiSend if self.ai_busy() => {
                let r = self.assistant.as_mut().map(|a| a.cancel());
                if let Some(Err(e)) = r {
                    self.hud.chrome_state.ai.status = e;
                }
                self.sync_ai_panel();
                Some(redraw())
            }
            ChromeAction::AiSend => Some(self.ai_send()),
            // New Chat: the conversation (and its workflow session, consent scope and
            // pending review) is dropped; the next Send starts a fresh one.
            ChromeAction::AiNewChat => {
                self.assistant = None;
                let p = &mut self.hud.chrome_state.ai;
                p.lines.clear();
                p.message.clear();
                p.status = "New chat".into();
                self.sync_ai_panel();
                Some(redraw())
            }
            ChromeAction::AiDecide(allow) => Some(self.ai_decide(*allow)),
            ChromeAction::AiRefreshModels => Some(self.ai_refresh_models()),
            ChromeAction::AiToggleBuild => Some(self.ai_toggle_build()),
            _ => None,
        }
    }

    /// Typed keys while an AI field has the focus (None: none has).
    #[cfg(test)]
    pub(super) fn ai_key(&mut self, key: Key, text: &str) -> Option<Changed> {
        self.ai_key_mods(key, 0, text)
    }

    /// [`Self::ai_key`] with modifiers: caret keys, Shift-selection, Ctrl+A/C/X/V edit
    /// the focused field mid-text (P-G5); Enter sends, Esc leaves the field.
    pub(super) fn ai_key_mods(&mut self, key: Key, mods: u32, text: &str) -> Option<Changed> {
        if self.hud.chrome_state.dock_tab != narwhal_host_chrome::DockTab::AiAssistant
            || self.hud.chrome_state.ai.focus.is_none()
        {
            return None;
        }
        let k = match key {
            Key::Ret | Key::NumpadEnter => DialogKey::Enter,
            Key::Esc => DialogKey::Escape,
            _ => {
                let Some(k) = super::report::text_key(key, mods, text, &mut *self.clipboard) else {
                    return Some(Changed::default());
                };
                if let Some(c) = self
                    .hud
                    .chrome_state
                    .ai
                    .text_key(k)
                    .filter(|c| !c.is_empty())
                {
                    self.clipboard.set(c);
                }
                return Some(redraw());
            }
        };
        match self.hud.chrome_state.ai.key(&k) {
            AiKey::Send => Some(self.ai_send()),
            _ => Some(redraw()),
        }
    }

    /// Sends the message box (a conversation starts on first use).
    fn ai_send(&mut self) -> Changed {
        let msg = self.hud.chrome_state.ai.message.trim().to_string();
        if msg.is_empty() {
            self.hud.chrome_state.ai.status = "Type a message first".into();
            return redraw();
        }
        if let Err(e) = self.ensure_assistant() {
            self.hud.chrome_state.ai.status = e;
            return redraw();
        }
        let r = self.assistant.as_mut().map(|a| a.ask(Some(&msg)));
        let p = &mut self.hud.chrome_state.ai;
        match r {
            Some(Ok(())) => {
                p.message.clear();
                p.edit.set("");
                p.status.clear();
                p.scroll = 0;
            }
            Some(Err(e)) => p.status = e,
            None => {}
        }
        self.sync_ai_panel();
        redraw()
    }

    fn ensure_assistant(&mut self) -> Result<(), String> {
        if self.assistant.is_some() {
            return Ok(());
        }
        self.ensure_authority()?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let session = format!("{:016x}{:016x}", std::process::id(), nanos);
        let transport: Arc<dyn Transport> = self
            .ai_transport
            .clone()
            .unwrap_or_else(|| Arc::new(crate::ai::NativeHttp));
        let a = Assistant::new(
            self.ai_config.clone(),
            &session,
            env!("CARGO_PKG_VERSION"),
            transport,
            Box::new(crate::automation::HostSolids),
        )?;
        let mut a = a;
        a.set_export_picker(Box::new(ask_export_destination));
        // Python `_ai_session`: shorter reasoning only for an OpenAI-compatible backend.
        let short =
            self.ai_config.provider_id == "openai_compatible" && self.ai_config.short_reasoning;
        if short {
            a.session_rpc(&json!({"op":"compatible_short_reasoning","enabled":true}))?;
        }
        self.assistant = Some(a);
        Ok(())
    }

    /// Whether an allowed AI viewport image waits to be rendered.
    pub fn ai_wants_capture(&self) -> bool {
        self.assistant
            .as_ref()
            .is_some_and(Assistant::wants_capture)
    }

    /// Hands the rendered active view (Err: none could be rendered) to the assistant,
    /// which shares it once (the person allowed it on the card) and continues the turn.
    pub fn ai_deliver_capture(&mut self, image: Result<Value, String>) -> Changed {
        let facts = self.host_facts();
        let (Some(ai), Some(auth)) = (self.assistant.as_mut(), self.history.authority.as_mut())
        else {
            return Changed::default();
        };
        let step = ai.deliver_capture(&mut auth.doc, &facts, image);
        self.after_ai_step(step)
    }

    /// The person's decision on the proposed change.
    fn ai_decide(&mut self, allow: bool) -> Changed {
        let facts = self.host_facts();
        let (Some(ai), Some(auth)) = (self.assistant.as_mut(), self.history.authority.as_mut())
        else {
            return redraw();
        };
        let step = ai.decide(&mut auth.doc, &facts, allow);
        self.after_ai_step(step)
    }

    /// One frame: a finished turn is taken and its tool calls run.
    pub fn ai_frame(&mut self) -> Changed {
        let discovered = self.ai_poll_discovery();
        if self.assistant.is_none() {
            return discovered.unwrap_or_default();
        }
        let facts = self.host_facts();
        let (Some(ai), Some(auth)) = (self.assistant.as_mut(), self.history.authority.as_mut())
        else {
            return Changed::default();
        };
        let step = ai.poll(&mut auth.doc, &facts);
        if !step.redraw && !step.document {
            return Changed::default();
        }
        self.after_ai_step(step)
    }

    /// Whether a turn is in flight (the event loop keeps waking for it).
    pub fn ai_busy(&self) -> bool {
        self.ai_discovering() || self.assistant.as_ref().is_some_and(Assistant::busy)
    }

    fn after_ai_step(&mut self, step: crate::ai::Step) -> Changed {
        let mut c = redraw();
        let mut step = step;
        loop {
            if step.document && self.refresh_display().is_ok() {
                self.seen_revision = self
                    .history
                    .authority
                    .as_ref()
                    .map_or(self.seen_revision, |a| a.doc.revision());
                c.upload = true;
            }
            // A frame/selection call waits for the App (it owns views and selection).
            let Some((kind, args)) = self.assistant.as_ref().and_then(Assistant::host_request)
            else {
                break;
            };
            let answer = match kind {
                "frame_objects" => self.ai_frame_objects(&args),
                "create_box" => self.ai_create_box(&args),
                _ => self.ai_select_objects(&args),
            };
            let facts = self.host_facts();
            let (Some(ai), Some(auth)) = (self.assistant.as_mut(), self.history.authority.as_mut())
            else {
                break;
            };
            step = ai.deliver_host(&mut auth.doc, &facts, answer);
        }
        self.sync_ai_panel();
        // Build on: a proposed batch runs without the review card (Python Build mode).
        // At most one automatic approval per review text (a decision that leaves the
        // same card up is not retried).
        if self.hud.chrome_state.ai.building && !self.ai_auto_approving {
            // Only modeling batches: sharing the view always asks (consent).
            let card = self.hud.chrome_state.ai.review.clone();
            if let Some(card) = card.filter(|c| c.starts_with("Approve AI change")) {
                let facts = self.host_facts();
                if let (Some(ai), Some(auth)) =
                    (self.assistant.as_mut(), self.history.authority.as_mut())
                {
                    let step = ai.decide(&mut auth.doc, &facts, true);
                    self.ai_auto_approving = true;
                    let more = self.after_ai_step(step);
                    self.ai_auto_approving = false;
                    c.upload |= more.upload;
                    c.geometry |= more.geometry;
                    if self.hud.chrome_state.ai.review.as_ref() != Some(&card) {
                        // A NEW card from the continued turn: approve it too.
                        let more = self.after_ai_step(crate::ai::Step::default());
                        c.upload |= more.upload;
                    }
                }
            }
        }
        self.sync();
        c
    }

    /// One exchange with the conversation's workflow session.
    fn ai_session_rpc(&self, request: &Value) -> Result<Value, String> {
        let a = self.assistant.as_ref().ok_or("view_unavailable")?;
        a.session_rpc(request)
    }

    /// MEASURED ai_modeling.py `select_objects`: the session plans the selection from the
    /// current selection, the requested objects' state and the layer table; the App
    /// selects exactly the planned objects. No camera, geometry or Undo change.
    /// Creates one approved AI box (MEASURED ai_box.publish): the live context must still
    /// equal the approved one, the box is the Box command's exact solid at the approved
    /// world origin and size (world axes), named `Box<n>`, as ONE Undo record "AI Box";
    /// unless it measures as an airtight solid of exactly six PLANE faces it is taken
    /// back out and nothing is published.
    fn ai_create_box(&mut self, approved: &Value) -> Result<Value, String> {
        if approved["status"] != "approved_box" {
            return Err("box_approval_required".into());
        }
        let (expected, args) = (&approved["context"], &approved["arguments"]);
        let facts = self.host_facts();
        let current = match (self.assistant.as_ref(), self.history.authority.as_ref()) {
            (Some(ai), Some(auth)) => ai.box_context(&auth.doc, &facts),
            _ => return Err("box_document_changed".into()),
        };
        if &current != expected {
            return Err("box_context_stale".into());
        }
        let three = |v: &Value| -> Option<[f64; 3]> {
            let a = v.as_array().filter(|a| a.len() == 3)?;
            let n: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
            (n.len() == 3 && n.iter().all(|x| x.is_finite())).then(|| [n[0], n[1], n[2]])
        };
        let (Some(o), Some(d)) = (three(&args["origin"]), three(&args["size"])) else {
            return Err("invalid_box_arguments".into());
        };
        let world = narwhal_command_core::protocol::CPlane {
            origin: o,
            x: [1.0, 0.0, 0.0],
            y: [0.0, 1.0, 0.0],
            z: [0.0, 0.0, 1.0],
        };
        let previous = self
            .history
            .authority
            .as_ref()
            .map(|a| a.edit_label.clone());
        let before = self.history.authority.as_ref().map(|a| a.doc.undo_count());
        self.history.set_label("AI Box");
        let made = self.perform(crate::commands::Effect::Box(
            o,
            [o[0] + d[0], o[1] + d[1], o[2]],
            d[2],
            world,
        ));
        if let Some(l) = previous {
            self.history.set_label(&l);
        }
        let (name, _) = made?;
        let auth = self
            .history
            .authority
            .as_mut()
            .ok_or("box_document_changed")?;
        let id = auth
            .doc
            .object_ids()
            .iter()
            .rev()
            .copied()
            .find(|id| {
                auth.doc
                    .object(*id)
                    .is_some_and(|o| o.attributes.name == name)
            })
            .ok_or("box_publication_failed")?;
        let measured = auth
            .doc
            .exact_shape_of(id)
            .and_then(hd::Master::measure)
            .map(|m| m.summary);
        let volume = match &measured {
            Ok(m)
                if m.get("airtight") == Some(&json!(true))
                    && m.get("face_types") == Some(&json!({"PLANE":6})) =>
            {
                m.get("volume").and_then(Value::as_f64)
            }
            _ => None,
        };
        let Some(volume) = volume.filter(|v| v.is_finite() && *v > 0.0) else {
            // Never publish an unverified box: take the record back out.
            if Some(auth.doc.undo_count()) != before {
                let _ = auth.doc.undo();
            }
            let _ = self.refresh_display();
            return Err("box_geometry_verification_failed".into());
        };
        Ok(
            json!({"object_id":id.to_uuid_string(),"name":name,"operation":"box",
            "created":true,"origin":args["origin"],"size":args["size"],
            "units":expected["units"],"closed_solid":true,"face_types":{"PLANE":6},
            "volume":volume,"undo":"AI Box"}),
        )
    }

    fn ai_select_objects(&mut self, args: &Value) -> Result<Value, String> {
        const MAX_SCAN: usize = 10_000;
        const MAX_SELECTION: usize = 64;
        const NIL: &str = "00000000-0000-0000-0000-000000000000";
        let doc = &self
            .history
            .authority
            .as_ref()
            .ok_or("selection_unavailable")?
            .doc;
        if doc.object_ids().len() > MAX_SCAN {
            return Err("scan_limit".into());
        }
        let shown: Vec<[u8; 16]> = self.scene.doc.objects.iter().map(|o| o.id).collect();
        let selected = self.scene.selected_ids();
        let truncated = selected.len() > MAX_SELECTION;
        let current: Vec<String> = selected
            .iter()
            .take(MAX_SELECTION)
            .map(|id| hd::Id(*id).to_uuid_string())
            .collect();
        let candidates: Vec<Value> = args["object_ids"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|v| {
                let text = v.as_str().unwrap_or("");
                let o = hd::Id::parse_uuid(text).and_then(|id| doc.object(id));
                let present = o.is_some_and(|o| shown.contains(&o.id.0));
                json!({"requested_id":text,
                    "object_id":o.map(|o| o.id.to_uuid_string()),
                    "layer_id":o.and_then(|o| doc.layer(o.attributes.layer))
                        .map(|l| l.id.to_uuid_string()),
                    "hidden":o.is_some_and(|o| o.attributes.hidden()),
                    "locked":o.is_some_and(|o| o.attributes.locked()),
                    "display_present":present,"display_visible":present})
            })
            .collect();
        let layers: Vec<Value> = doc
            .layers()
            .iter()
            .map(|l| {
                let parent = l.parent.to_uuid_string();
                json!({"id":l.id.to_uuid_string(),
                    "parent_id":if parent == NIL { Value::Null } else { json!(parent) },
                    "visible":l.visible,"locked":l.locked})
            })
            .collect();
        let plan = crate::ai::rpc(
            0,
            &json!({"op":"plan_selection","mode":args["mode"],"object_ids":args["object_ids"],
                "expected_selection_ids":args["expected_selection_ids"],
                "expected_selection_token":args.get("expected_selection_token"),
                "current_selection_ids":current,"current_selection_truncated":truncated,
                "current_selection_token":null,"candidates":candidates,"layers":layers}),
        )?;
        let mut ids = Vec::new();
        for v in plan["selected_ids"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            match v.as_str().and_then(hd::Id::parse_uuid) {
                Some(id) if shown.contains(&id.0) => ids.push(id.0),
                _ => return Err("display_unavailable".into()),
            }
        }
        self.scene.reselect(&ids);
        Ok(plan)
    }

    /// MEASURED ai_modeling.py `frame_objects`: the objects' exact bounds (OCCT, never
    /// display meshes), the session's view basis for a requested direction, the objects
    /// selected and zoomed to, and in perspective the session's conservative fit. The
    /// active viewport only; the document is not changed.
    fn ai_frame_objects(&mut self, args: &Value) -> Result<Value, String> {
        let ids: Vec<String> = args["object_ids"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|v| v.as_str().unwrap_or("").to_string())
            .collect();
        let doc = &self
            .history
            .authority
            .as_ref()
            .ok_or("view_unavailable")?
            .doc;
        let shown: Vec<[u8; 16]> = self.scene.doc.objects.iter().map(|o| o.id).collect();
        let mut bounds = Vec::new();
        let mut picked = Vec::new();
        for text in &ids {
            let id = hd::Id::parse_uuid(text)
                .filter(|id| doc.object(*id).is_some())
                .ok_or("object_not_found")?;
            if !shown.contains(&id.0) {
                return Err("display_unavailable".into());
            }
            let b = doc.exact_bounds(id).map_err(|e| e.message().to_string())?;
            bounds.push([[b[0], b[1], b[2]], [b[3], b[4], b[5]]]);
            picked.push(id.0);
        }
        if bounds.is_empty() {
            return Err("object_not_found".into());
        }
        let direction = args.get("view_direction").filter(|d| !d.is_null());
        let rotation = match direction {
            Some(d) => {
                let r = self.ai_session_rpc(&json!({"op":"modeling_view","direction":d}))?;
                let m: [[f64; 3]; 3] = serde_json::from_value(r["rotation_rows"].clone())
                    .map_err(|_| "view_unavailable")?;
                Some(quaternion(m))
            }
            None => None,
        };
        let lo: [f64; 3] =
            std::array::from_fn(|i| bounds.iter().map(|b| b[0][i]).fold(f64::INFINITY, f64::min));
        let hi: [f64; 3] = std::array::from_fn(|i| {
            bounds
                .iter()
                .map(|b| b[1][i])
                .fold(f64::NEG_INFINITY, f64::max)
        });
        self.scene.reselect(&picked);
        let cam = self.scene.camera_mut();
        if let Some(q) = rotation {
            cam.rotation = q;
            cam.parallel = false;
        }
        cam.zoom_extents(lo, hi);
        if !cam.parallel {
            // The projection's x/y scales (window_matrix[0][0], [1][1]): the view rows
            // are unit vectors, so each scaled row's length is its scale.
            let m = cam.view_projection();
            let scale =
                |r: usize| (m[4 * r].powi(2) + m[4 * r + 1].powi(2) + m[4 * r + 2].powi(2)).sqrt();
            let fit = self.ai_session_rpc(
                &json!({"op":"modeling_frame","bounds":bounds,"projection":[scale(0),scale(1)]}),
            )?;
            let center: [f64; 3] =
                serde_json::from_value(fit["center"].clone()).map_err(|_| "view_unavailable")?;
            let distance = fit["distance"].as_f64().ok_or("view_unavailable")?;
            let cam = self.scene.camera_mut();
            cam.target = center;
            cam.distance = cam.distance.max(distance);
        }
        Ok(
            json!({"framed":true,"object_ids":ids,"scope":"active_viewport",
            "document_mutated":false,"view_direction":direction}),
        )
    }

    fn sync_ai_panel(&mut self) {
        let p = &mut self.hud.chrome_state.ai;
        match &self.assistant {
            Some(a) => {
                p.lines = a
                    .lines
                    .iter()
                    .map(|l| (l.role.to_string(), l.text.clone()))
                    .collect();
                p.busy = a.busy();
                p.review = a.review_text();
            }
            None => {
                p.busy = false;
                p.review = None;
            }
        }
    }
}

/// A rotation matrix (rows) as the camera's `(w, x, y, z)` quaternion (view to world,
/// as Blender's `Matrix.to_quaternion`).
fn quaternion(m: [[f64; 3]; 3]) -> [f64; 4] {
    let t = m[0][0] + m[1][1] + m[2][2];
    let q = if t > 0.0 {
        let s = (t + 1.0).sqrt() * 2.0;
        [
            0.25 * s,
            (m[2][1] - m[1][2]) / s,
            (m[0][2] - m[2][0]) / s,
            (m[1][0] - m[0][1]) / s,
        ]
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
        [
            (m[2][1] - m[1][2]) / s,
            0.25 * s,
            (m[0][1] + m[1][0]) / s,
            (m[0][2] + m[2][0]) / s,
        ]
    } else if m[1][1] > m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
        [
            (m[0][2] - m[2][0]) / s,
            (m[0][1] + m[1][0]) / s,
            0.25 * s,
            (m[1][2] + m[2][1]) / s,
        ]
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
        [
            (m[1][0] - m[0][1]) / s,
            (m[0][2] + m[2][0]) / s,
            (m[1][2] + m[2][1]) / s,
            0.25 * s,
        ]
    };
    let n = q.iter().map(|c| c * c).sum::<f64>().sqrt();
    q.map(|c| c / n)
}

/// The Save chooser for an AI export's NEW destination (MEASURED ai_modeling.py:
/// "AI export -- choose a NEW destination"). Cancel declines the export.
fn ask_export_destination(ext: &str) -> crate::ai::Pick {
    let start = super::start_dir(None).join(format!("AI-export.{ext}"));
    match super::choose_file(
        true,
        "AI export -- choose a NEW destination",
        &start,
        &[(crate::ai_export::Format::label_for_extension(ext), &[ext])],
    ) {
        super::Chosen::Path(p) => crate::ai::Pick::Path(p),
        super::Chosen::Cancelled => crate::ai::Pick::Cancelled,
        super::Chosen::Unavailable => crate::ai::Pick::Unavailable,
    }
}

/// Renders the active viewport offscreen for an allowed AI viewport image.
pub fn service_ai_capture(app: &mut App, gpu: &crate::render::Gpu) -> Option<Changed> {
    if !app.ai_wants_capture() {
        return None;
    }
    let image = app
        .scene
        .capture(gpu, app.scene.active)
        .and_then(|(w, h, rgba)| crate::ai::viewport_image(w, h, &rgba));
    Some(app.ai_deliver_capture(image))
}

#[cfg(test)]
mod tests {
    use super::super::tests::app;
    use super::*;
    use crate::ai::tests::{wire, Fake};
    use narwhal_host_chrome::DockTab;
    use serde_json::json;
    use std::sync::Mutex;

    fn settle(a: &mut App) {
        for _ in 0..500 {
            a.ai_frame();
            if !a.ai_busy() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    fn objects(a: &App) -> usize {
        a.history
            .authority
            .as_ref()
            .map_or(0, |x| x.doc.object_ids().len())
    }

    /// The settings dialog (#1134): Cancel, and closing with the Settings toggle,
    /// discard the edits (the panel shows the saved settings again, the preferences
    /// file and the document are untouched); Save returns the typed settings, which
    /// take effect, and closes them.
    #[test]
    fn ai_settings_cancel_discards_and_save_applies() {
        let dir = std::env::temp_dir().join(format!("nw-host-ai-c-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = dir.join("prefs.json");
        std::fs::write(&prefs, r#"{"theme":"dark"}"#).unwrap();
        let mut a = app();
        a.load_prefs(prefs.clone());
        a.hud.chrome_state.dock_tab = DockTab::AiAssistant;
        // Opening the session normalises the file in the background (load_prefs -> sync);
        // that write lands before the baseline, or it races every comparison below.
        a.sync();
        a.wait_for_prefs_writer();
        let saved = a.ai_config.clone();
        let file = std::fs::read_to_string(&prefs).unwrap();
        let n = objects(&a);
        for cancel in [
            ChromeAction::AiCancelSettings,
            ChromeAction::AiToggleSettings,
        ] {
            for act in [
                ChromeAction::AiToggleSettings,
                ChromeAction::AiNextProvider,
                ChromeAction::AiToggleConsent,
                ChromeAction::AiFocus(Some(narwhal_host_chrome::AiField::Model)),
            ] {
                a.ai_action(&act).unwrap();
            }
            assert!(a.hud.chrome_state.ai.settings_open);
            a.ai_key(Key::A, "x").unwrap();
            a.ai_action(&cancel).unwrap();
            let p = &a.hud.chrome_state.ai;
            assert!(!p.settings_open, "{cancel:?} closes");
            assert_eq!(a.ai_config, saved, "{cancel:?} keeps the saved settings");
            assert_eq!(p.model, saved.model, "{cancel:?} discards the typed model");
            assert_eq!(p.include_document, saved.include_selection);
            a.wait_for_prefs_writer();
            assert_eq!(std::fs::read_to_string(&prefs).unwrap(), file);
            assert_eq!(objects(&a), n);
        }
        // Save: the typed settings take effect and the settings close.
        for act in [
            ChromeAction::AiToggleSettings,
            ChromeAction::AiFocus(Some(narwhal_host_chrome::AiField::Model)),
        ] {
            a.ai_action(&act).unwrap();
        }
        a.ai_key(Key::A, "z").unwrap();
        a.ai_action(&ChromeAction::AiSaveSettings).unwrap();
        assert!(!a.hud.chrome_state.ai.settings_open, "Save closes");
        assert_eq!(a.ai_config.model, format!("{}z", saved.model));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Settings typed into the panel are saved under the shared keys (never a key),
    /// come back in the next session, and a typed message sent through the panel
    /// proposes a change that waits for Approve and then lands as one Undo record.
    #[test]
    fn the_panel_saves_settings_and_asks_before_changing_the_document() {
        let dir = std::env::temp_dir().join(format!("nw-host-ai-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = dir.join("prefs.json");
        std::fs::write(&prefs, r#"{"theme":"dark"}"#).unwrap();
        let mut a = app();
        a.load_prefs(prefs.clone());
        a.hud.chrome_state.dock_tab = DockTab::AiAssistant;
        for act in [
            ChromeAction::AiToggleSettings,
            ChromeAction::AiToggleConsent,
            ChromeAction::AiFocus(Some(narwhal_host_chrome::AiField::Model)),
        ] {
            a.ai_action(&act).unwrap();
        }
        for c in "qwen-test".chars() {
            a.ai_key(Key::A, &c.to_string()).unwrap();
        }
        a.ai_action(&ChromeAction::AiSaveSettings).unwrap();
        assert_eq!(a.hud.chrome_state.ai.status, "Settings saved");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&prefs).unwrap()).unwrap();
        assert_eq!(saved["theme"], "dark", "other keys kept");
        assert_eq!(saved["ai_config"]["model"], "qwen-test");
        assert_eq!(saved["ai_config"]["credential_env"], "LM_STUDIO_API_KEY");
        assert_eq!(saved["ai_include_selection"], true);
        let mut b = app();
        b.load_prefs(prefs.clone());
        assert_eq!(b.ai_config, a.ai_config, "the next session reads them back");
        let _ = std::fs::remove_dir_all(&dir);

        // A conversation through the panel, with a scripted provider.
        let batch = json!({"label":"Box","steps":[{"id":"b","name":"Box","publish":true,
            "replace":null,"action":{"op":"box","origin":[0,0,0],"size":[1,2,3]}}]});
        let fake = Arc::new(Fake(
            Mutex::new(vec![
                wire("Done.", &[]),
                wire("Building.", &[("m", "narwhal_model", batch)]),
            ]),
            Mutex::new(Vec::new()),
        ));
        a.ai_transport = Some(fake.clone());
        a.ai_action(&ChromeAction::AiFocus(Some(
            narwhal_host_chrome::AiField::Message,
        )))
        .unwrap();
        for c in "a box".chars() {
            a.ai_key(Key::A, &c.to_string()).unwrap();
        }
        a.ai_key(Key::Ret, "").unwrap();
        settle(&mut a);
        let p = &a.hud.chrome_state.ai;
        assert!(p.message.is_empty(), "sent");
        assert!(
            p.lines.contains(&("user".into(), "a box".into())),
            "{:?}",
            p.lines
        );
        assert!(
            p.review.as_deref().is_some_and(|r| r.contains("Box")),
            "{:?}",
            p.review
        );
        assert_eq!(objects(&a), 0, "nothing before Approve");
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        let c = a.ai_action(&ChromeAction::AiDecide(true)).unwrap();
        assert!(c.upload, "the display is refreshed");
        assert_eq!(objects(&a), 1);
        assert_eq!(a.scene.doc.objects.len(), 1, "the viewport shows it");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos + 1,
            "one Undo record"
        );
        settle(&mut a);
        let p = &a.hud.chrome_state.ai;
        assert!(p.review.is_none());
        assert!(
            p.lines.contains(&("assistant".into(), "Done.".into())),
            "{:?}",
            p.lines
        );
        assert_eq!(fake.1.lock().unwrap().len(), 2);
    }

    /// P-G3: Build on runs a proposed modeling batch without the review card (one Undo
    /// record); Build off waits for Approve.
    #[test]
    fn build_mode_runs_modeling_batches_without_review() {
        let mut a = app();
        a.hud.chrome_state.dock_tab = DockTab::AiAssistant;
        a.ai_action(&ChromeAction::AiToggleSettings).unwrap();
        a.ai_action(&ChromeAction::AiToggleConsent).unwrap();
        a.hud.chrome_state.ai.model = "m".into();
        a.ai_action(&ChromeAction::AiSaveSettings).unwrap();
        a.ai_action(&ChromeAction::AiToggleBuild).unwrap();
        assert!(a.hud.chrome_state.ai.building);
        let batch = json!({"label":"Box","steps":[{"id":"b","name":"Box","publish":true,
            "replace":null,"action":{"op":"box","origin":[0,0,0],"size":[1,2,3]}}]});
        let fake = Arc::new(Fake(
            Mutex::new(vec![
                wire("Done.", &[]),
                wire("Building.", &[("m", "narwhal_model", batch)]),
            ]),
            Mutex::new(Vec::new()),
        ));
        a.ai_transport = Some(fake.clone());
        a.hud.chrome_state.ai.message = "a box".into();
        a.ai_action(&ChromeAction::AiSend).unwrap();
        settle(&mut a);
        assert_eq!(objects(&a), 1, "built without Approve");
        assert!(a.hud.chrome_state.ai.review.is_none());
    }

    /// Sphere, cylinder and cone steps of an AI batch (MEASURED ai_modeling._construct:
    /// bridge.make_sphere / make_cylinder / make_cone along world +Z) are exact OCCT
    /// recipe solids -- airtight, exactly their analytic faces, closed-form volumes --
    /// approved as ONE Undo record; nothing is tessellated into geometry.
    #[test]
    #[cfg(feature = "exact")]
    fn ai_batch_spheres_cylinders_and_cones_are_exact_solids() {
        let mut a = app();
        a.hud.chrome_state.dock_tab = DockTab::AiAssistant;
        a.ai_action(&ChromeAction::AiToggleSettings).unwrap();
        a.ai_action(&ChromeAction::AiToggleConsent).unwrap();
        a.hud.chrome_state.ai.model = "m".into();
        a.ai_action(&ChromeAction::AiSaveSettings).unwrap();
        let step = |id: &str, action: Value| json!({"id":id,"name":id,"publish":true,"replace":null,"action":action});
        let batch = json!({"label":"Parts","steps":[
            step("S", json!({"op":"sphere","center":[1,2,3],"radius":2})),
            step("Y", json!({"op":"cylinder","center":[10,0,0],"radius":1,"height":4})),
            step("C", json!({"op":"cone","center":[20,0,1],"radius":3,"height":2})),
            step("B", json!({"op":"box","origin":[30,1,2],"size":[2,3,4]})),
        ]});
        let fake = Arc::new(Fake(
            Mutex::new(vec![
                wire("Done.", &[]),
                wire("Building.", &[("m", "narwhal_model", batch)]),
            ]),
            Mutex::new(Vec::new()),
        ));
        a.ai_transport = Some(fake.clone());
        a.hud.chrome_state.ai.message = "parts".into();
        a.ai_action(&ChromeAction::AiSend).unwrap();
        settle(&mut a);
        let p = &a.hud.chrome_state.ai;
        assert!(p.review.is_some(), "{:?}", p.lines);
        assert_eq!(objects(&a), 0, "nothing before Approve");
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.ai_action(&ChromeAction::AiDecide(true)).unwrap();
        let auth = a.history.authority.as_ref().unwrap();
        assert_eq!(
            auth.doc.undo_count(),
            undos + 1,
            "one Undo record {:?}",
            a.hud.chrome_state.ai.lines
        );
        assert_eq!(
            auth.doc.object_ids().len(),
            4,
            "{:?}",
            a.hud.chrome_state.ai.lines
        );
        let pi = std::f64::consts::PI;
        let want = [
            (
                "S",
                json!({"SPHERE":1}),
                4.0 / 3.0 * pi * 8.0,
                [-1.0, 0.0, 1.0, 3.0, 4.0, 5.0],
            ),
            (
                "Y",
                json!({"CYLINDER":1,"PLANE":2}),
                pi * 4.0,
                [9.0, -1.0, 0.0, 11.0, 1.0, 4.0],
            ),
            (
                "C",
                json!({"CONE":1,"PLANE":1}),
                pi * 9.0 * 2.0 / 3.0,
                [17.0, -3.0, 1.0, 23.0, 3.0, 3.0],
            ),
            // a box is 6 PLANE faces in its master, never 6 bilinear B-spline patches
            (
                "B",
                json!({"PLANE":6}),
                24.0,
                [30.0, 1.0, 2.0, 32.0, 4.0, 6.0],
            ),
        ];
        for (name, faces, volume, bounds) in want {
            let id = *auth
                .doc
                .object_ids()
                .iter()
                .find(|id| auth.doc.object(**id).unwrap().attributes.name == name)
                .unwrap();
            let m = hd::Master::measure(auth.doc.exact_shape_of(id).unwrap()).unwrap();
            assert_eq!(m.summary["face_types"], faces, "{name}");
            assert_eq!(m.summary["airtight"], json!(true), "{name}");
            let v = m.summary["volume"].as_f64().unwrap();
            assert!((v - volume).abs() < 1e-6 * volume, "{name} {v} {volume}");
            let b: Vec<f64> = serde_json::from_value(m.summary["bounds"].clone()).unwrap();
            for (got, w) in b.iter().zip(bounds) {
                assert!((got - w).abs() < 1e-3, "{name} {b:?}");
            }
        }
    }

    /// An AI box (MEASURED ai_box.publish): nothing until the card is approved, even
    /// with Build on; Approve creates ONE exact solid (six PLANE faces, airtight, the
    /// closed-form volume) named `Box<n>` at the approved world origin, as ONE Undo
    /// record "AI Box", and the model gets the receipt; Undo removes it.
    #[test]
    #[cfg(feature = "exact")]
    fn an_approved_ai_box_is_one_exact_solid_and_one_undo_record() {
        let mut a = app();
        a.hud.chrome_state.dock_tab = DockTab::AiAssistant;
        a.ai_action(&ChromeAction::AiToggleSettings).unwrap();
        a.ai_action(&ChromeAction::AiToggleConsent).unwrap();
        a.hud.chrome_state.ai.model = "m".into();
        a.ai_action(&ChromeAction::AiSaveSettings).unwrap();
        a.ai_action(&ChromeAction::AiToggleBuild).unwrap();
        let fake = Arc::new(Fake(
            Mutex::new(vec![
                wire("Done.", &[]),
                wire(
                    "Proposing.",
                    &[(
                        "bx",
                        "narwhal_create_box",
                        json!({"origin":[1,2,3],"size":[4,5,6]}),
                    )],
                ),
            ]),
            Mutex::new(Vec::new()),
        ));
        a.ai_transport = Some(fake.clone());
        a.hud.chrome_state.ai.message = "a box".into();
        a.ai_action(&ChromeAction::AiSend).unwrap();
        settle(&mut a);
        assert_eq!(objects(&a), 0, "Build mode never approves a box card");
        let card = a.hud.chrome_state.ai.review.clone().unwrap_or_default();
        assert!(card.starts_with("Create this box?"), "{card}");
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        let c = a.ai_action(&ChromeAction::AiDecide(true)).unwrap();
        assert!(c.upload, "the display is refreshed");
        assert_eq!(objects(&a), 1);
        assert_eq!(a.scene.doc.objects.len(), 1, "the viewport shows it");
        let auth = a.history.authority.as_ref().unwrap();
        assert_eq!(
            auth.doc.undo_count(),
            undos + 1,
            "one Undo record {:?}",
            a.hud.chrome_state.ai.lines
        );
        let id = auth.doc.object_ids()[0];
        let o = auth.doc.object(id).unwrap();
        assert_eq!(o.attributes.name, "Box1");
        let m = hd::Master::measure(auth.doc.exact_shape_of(id).unwrap()).unwrap();
        assert_eq!(m.summary["face_types"], json!({"PLANE":6}));
        assert_eq!(m.summary["airtight"], json!(true));
        let v = m.summary["volume"].as_f64().unwrap();
        assert!((v - 120.0).abs() < 1e-9, "{v}");
        let b: Vec<f64> = serde_json::from_value(m.summary["bounds"].clone()).unwrap();
        for (got, want) in b.iter().zip([1.0, 2.0, 3.0, 5.0, 7.0, 9.0]) {
            assert!((got - want).abs() < 1e-6, "{b:?}");
        }
        assert_eq!(
            a.history.authority.as_ref().unwrap().edit_label,
            "",
            "label restored"
        );
        settle(&mut a);
        let p = &a.hud.chrome_state.ai;
        assert!(p.review.is_none());
        assert!(
            p.lines
                .contains(&("status".into(), "Created Box1. Undo: AI Box.".into())),
            "{:?}",
            p.lines
        );
        assert!(
            p.lines.contains(&("assistant".into(), "Done.".into())),
            "{:?}",
            p.lines
        );
        let body = fake.1.lock().unwrap()[1].to_string();
        for want in [
            r#"\"operation\":\"box\""#,
            r#"\"undo\":\"AI Box\""#,
            r#"\"face_types\":{\"PLANE\":6}"#,
            r#"\"name\":\"Box1\""#,
        ] {
            assert!(body.contains(want), "{want} in {body}");
        }
        let doc = &mut a.history.authority.as_mut().unwrap().doc;
        assert_eq!(doc.undo_name(), Some("AI Box"));
        doc.undo().unwrap();
        assert_eq!(doc.object_ids().len(), 0, "Undo removes it");
    }

    /// An approval whose context no longer matches the live document (another change,
    /// another layer) creates nothing (MEASURED ai_box.publish `box_context_stale`).
    #[test]
    #[cfg(feature = "exact")]
    fn a_stale_ai_box_approval_creates_nothing() {
        let mut a = app();
        let fake = Arc::new(Fake(
            Mutex::new(vec![wire("ok", &[])]),
            Mutex::new(Vec::new()),
        ));
        a.ai_transport = Some(fake);
        a.hud.chrome_state.dock_tab = DockTab::AiAssistant;
        a.ai_action(&ChromeAction::AiToggleSettings).unwrap();
        a.ai_action(&ChromeAction::AiToggleConsent).unwrap();
        a.hud.chrome_state.ai.model = "m".into();
        a.ai_action(&ChromeAction::AiSaveSettings).unwrap();
        a.hud.chrome_state.ai.message = "hi".into();
        a.ai_action(&ChromeAction::AiSend).unwrap();
        settle(&mut a);
        let facts = a.host_facts();
        let live = a
            .assistant
            .as_ref()
            .unwrap()
            .box_context(&a.history.authority.as_ref().unwrap().doc, &facts);
        let mut stale = live.clone();
        stale["tolerance"] = json!(0.5);
        let approved = |c: &Value| {
            json!({"status":"approved_box","context":c,
                "arguments":{"origin":[0.0,0.0,0.0],"size":[1.0,1.0,1.0]}})
        };
        assert_eq!(
            a.ai_create_box(&approved(&stale)),
            Err("box_context_stale".to_string())
        );
        let mut not_approved = approved(&live);
        not_approved["status"] = json!("rejected");
        assert!(a.ai_create_box(&not_approved).is_err());
        assert_eq!(objects(&a), 0);
        assert!(
            a.ai_create_box(&approved(&live)).is_ok(),
            "the live context creates it"
        );
        assert_eq!(objects(&a), 1);
    }

    /// P-G5: a pasted multi-line message is edited mid-text, Shift-selected, copied
    /// and replaced; the conversation scrolls back with the wheel.
    #[test]
    fn composer_edits_mid_text_and_transcript_scrolls() {
        use crate::camera::{MOD_CTRL, MOD_SHIFT};
        let mut a = app();
        a.hud.chrome_state.dock_tab = DockTab::AiAssistant;
        a.ai_action(&ChromeAction::AiFocus(Some(
            narwhal_host_chrome::AiField::Message,
        )))
        .unwrap();
        a.clipboard.set("make a box\n20 mm wide".into());
        a.ai_key_mods(Key::V, MOD_CTRL, "").unwrap();
        assert_eq!(a.hud.chrome_state.ai.message, "make a box\n20 mm wide");
        // Caret back before "wide"; insert "very " mid-text.
        for _ in 0..4 {
            a.ai_key_mods(Key::Left, 0, "").unwrap();
        }
        for c in "very ".chars() {
            a.ai_key_mods(Key::A, 0, &c.to_string()).unwrap();
        }
        assert_eq!(a.hud.chrome_state.ai.message, "make a box\n20 mm very wide");
        // Shift-select "wide", copy it, then type over it.
        a.ai_key_mods(Key::End, 0, "").unwrap();
        for _ in 0..4 {
            a.ai_key_mods(Key::Left, MOD_SHIFT, "").unwrap();
        }
        a.ai_key_mods(Key::C, MOD_CTRL, "").unwrap();
        assert_eq!(a.clipboard.get().as_deref(), Some("wide"));
        for c in "tall".chars() {
            a.ai_key_mods(Key::A, 0, &c.to_string()).unwrap();
        }
        assert_eq!(a.hud.chrome_state.ai.message, "make a box\n20 mm very tall");
        // A long conversation: the wheel over the panel scrolls back to older lines.
        a.hud.chrome_state.ai.lines = (0..60)
            .map(|k| ("assistant".to_string(), format!("answer {k}")))
            .collect();
        let (w, h) = (1280u32, 800u32);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.hud.chrome_state.dock_tab = DockTab::AiAssistant;
        let mut mono = |t: &str, _: f64| t.chars().count() as f64 * 7.0;
        let texts = |a: &mut App, mono: &mut dyn FnMut(&str, f64) -> f64| {
            let list = a.hud.encode(w, h, mono).unwrap();
            String::from_utf8_lossy(&list).into_owned()
        };
        let before = texts(&mut a, &mut mono);
        assert!(before.contains("answer 59"), "newest shown");
        let body = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .frame()
            .rect_of(&narwhal_host_chrome::Target::AiNewChat)
            .unwrap();
        let (x, y) = ((body[0] + body[2]) / 2.0, h as f64 - body[3] - 120.0);
        for _ in 0..40 {
            a.chrome_wheel(x, y, 1.0);
        }
        assert!(a.hud.chrome_state.ai.scroll > 0, "scrolled back");
        let after = texts(&mut a, &mut mono);
        assert!(
            !after.contains("answer 59"),
            "the newest scrolled out of view"
        );
    }

    /// A viewport image request shows its consent card in the panel; Allow hands the
    /// rendering to the App, which delivers it and the turn continues.
    #[test]
    fn the_panel_asks_before_sharing_the_view() {
        let mut a = app();
        a.hud.chrome_state.dock_tab = DockTab::AiAssistant;
        a.ai_config.model = "fixture".into();
        a.ai_config.include_selection = true;
        let fake = Arc::new(Fake(
            Mutex::new(vec![
                wire("Looks fine.", &[]),
                wire("", &[("cap", "narwhal_capture_view", json!({}))]),
            ]),
            Mutex::new(Vec::new()),
        ));
        a.ai_transport = Some(fake.clone());
        a.hud.chrome_state.ai.message = "look".into();
        a.ai_send();
        settle(&mut a);
        let card = a.hud.chrome_state.ai.review.clone();
        assert!(
            card.as_deref()
                .is_some_and(|c| c.contains("Share active viewport image")),
            "{card:?}"
        );
        assert!(!a.ai_wants_capture(), "nothing rendered before Allow");
        a.ai_action(&ChromeAction::AiDecide(true)).unwrap();
        assert!(a.ai_wants_capture());
        assert!(a.hud.chrome_state.ai.review.is_none());
        let rgba = vec![128u8; 64 * 48 * 4];
        a.ai_deliver_capture(crate::ai::viewport_image(64, 48, &rgba));
        assert!(!a.ai_wants_capture());
        settle(&mut a);
        assert!(
            a.hud
                .chrome_state
                .ai
                .lines
                .contains(&("assistant".into(), "Looks fine.".into())),
            "{:?}",
            a.hud.chrome_state.ai.lines
        );
        assert!(fake.1.lock().unwrap()[1]
            .to_string()
            .contains("data:image/jpeg;base64,"));
    }

    /// Selection and framing calls are carried out by the App on its own selection and
    /// active view (MEASURED ai_modeling.py select_objects / frame_objects), with no
    /// card, no document change and no Undo record.
    #[test]
    fn the_app_selects_and_frames_for_the_assistant() {
        let mut a = app();
        a.ai_config.model = "fixture".into();
        a.ai_config.include_selection = true;
        a.ensure_authority().unwrap();
        let ids: Vec<String> = {
            let doc = &mut a.history.authority.as_mut().unwrap().doc;
            let layer = doc.current_layer();
            let boxes: Vec<_> = [0.0, 40.0]
                .iter()
                .map(|x: &f64| {
                    let (lo, hi) = (*x, x + 2.0);
                    let b = hd::build::brep_box([
                        [lo, 0.0, 0.0],
                        [hi, 0.0, 0.0],
                        [hi, 2.0, 0.0],
                        [lo, 2.0, 0.0],
                        [lo, 0.0, 2.0],
                        [hi, 0.0, 2.0],
                        [hi, 2.0, 2.0],
                        [lo, 2.0, 2.0],
                    ])
                    .unwrap();
                    doc.new_object(b, layer).unwrap()
                })
                .collect();
            let mut t = doc.begin("fixture");
            let ids = boxes
                .into_iter()
                .map(|o| t.add_object(o).unwrap().to_uuid_string())
                .collect();
            assert!(t.commit());
            ids
        };
        a.refresh_display().unwrap();
        a.seen_revision = a.history.authority.as_ref().unwrap().doc.revision();
        let fake = Arc::new(Fake(
            Mutex::new(vec![
                wire("Framed.", &[]),
                wire(
                    "",
                    &[
                        (
                            "s",
                            "narwhal_select",
                            json!({"mode":"replace","object_ids":[ids[0]],
                                "expected_selection_ids":[]}),
                        ),
                        (
                            "f",
                            "narwhal_frame",
                            json!({"object_ids":[ids[1]],"view_direction":[1.0,0.0,0.0]}),
                        ),
                    ],
                ),
            ]),
            Mutex::new(Vec::new()),
        ));
        a.ai_transport = Some(fake.clone());
        a.hud.chrome_state.ai.message = "show it".into();
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.ai_send();
        settle(&mut a);
        let body = fake.1.lock().unwrap().last().unwrap().clone();
        let tool = |id: &str| -> Value {
            let m = body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["role"] == "tool" && m["tool_call_id"] == id)
                .cloned()
                .unwrap();
            serde_json::from_str(m["content"].as_str().unwrap()).unwrap()
        };
        let (s, f) = (tool("s"), tool("f"));
        assert_eq!(s["is_error"], false, "{s}");
        assert_eq!(f["is_error"], false, "{f}");
        assert_eq!(f["output"]["framed"], true, "{f}");
        // Framing selects what it frames: the second box, looked at from +X.
        let picked = hd::Id::parse_uuid(&ids[1]).unwrap().0;
        assert_eq!(a.scene.selected_ids(), vec![picked]);
        let cam = a.scene.camera();
        assert!(
            (cam.target[0] - 41.0).abs() < 1e-9 && (cam.target[2] - 1.0).abs() < 1e-9,
            "centred on the exact bounds: {:?}",
            cam.target
        );
        // The session's conservative perspective fit (modeling::framing) holds.
        let m = cam.view_projection();
        let sx = (m[0].powi(2) + m[1].powi(2) + m[2].powi(2)).sqrt();
        let sy = (m[4].powi(2) + m[5].powi(2) + m[6].powi(2)).sqrt();
        let fit = 3f64.sqrt() * (1.0 + sx.max(sy).powi(2)).sqrt() * 1.15;
        assert!(cam.distance >= fit - 1e-9, "{} < {fit}", cam.distance);
        let fwd = cam.forward();
        assert!((fwd[0] + 1.0).abs() < 1e-9, "looking along -X: {fwd:?}");
        assert!(!cam.parallel);
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos,
            "no document change"
        );
        assert!(a
            .hud
            .chrome_state
            .ai
            .lines
            .contains(&("assistant".into(), "Framed.".into())));
    }

    /// A selection call alone selects exactly the planned objects.
    #[test]
    fn a_selection_call_selects_the_planned_objects() {
        let mut a = app();
        a.ai_config.model = "fixture".into();
        a.ai_config.include_selection = true;
        a.ensure_authority().unwrap();
        let id = {
            let doc = &mut a.history.authority.as_mut().unwrap().doc;
            let layer = doc.current_layer();
            let cv = [0.0, 0.0, 0.0, 3.0, 0.0, 0.0];
            let c = hd::build::nurbs_curve(3, false, 2, 2, &cv, &[0.0, 1.0]).unwrap();
            let o = doc.new_object(c, layer).unwrap();
            let mut t = doc.begin("fixture");
            let id = t.add_object(o).unwrap();
            assert!(t.commit());
            id
        };
        a.refresh_display().unwrap();
        a.seen_revision = a.history.authority.as_ref().unwrap().doc.revision();
        let fake = Arc::new(Fake(
            Mutex::new(vec![
                wire("Selected.", &[]),
                wire(
                    "",
                    &[(
                        "s",
                        "narwhal_select",
                        json!({"mode":"replace","object_ids":[id.to_uuid_string()],
                            "expected_selection_ids":[]}),
                    )],
                ),
            ]),
            Mutex::new(Vec::new()),
        ));
        a.ai_transport = Some(fake.clone());
        a.hud.chrome_state.ai.message = "select".into();
        a.ai_send();
        settle(&mut a);
        let body = fake.1.lock().unwrap().last().unwrap().to_string();
        assert_eq!(
            a.scene.selected_ids(),
            vec![id.0],
            "{:?} {}",
            a.hud.chrome_state.ai.lines,
            fake.1.lock().unwrap().len()
        );
        assert!(body.contains("tool_call_id"), "the result was sent: {body}");
    }

    /// P-G2: the panel's bottom row is Send / New Chat / Settings (the Python app's
    /// buttons); while a turn is in flight Send reads Cancel and a real click on it
    /// cancels the turn (its late reply is dropped); New Chat drops the conversation
    /// and the next Send starts a fresh one.
    #[test]
    fn send_cancels_in_flight_and_new_chat_starts_over() {
        use narwhal_host_chrome::Target;
        struct Slow(Mutex<u32>);
        impl Transport for Slow {
            fn send(&self, _: u64, _: &Value, _: Option<String>) -> Value {
                let n = {
                    let mut n = self.0.lock().unwrap();
                    *n += 1;
                    *n
                };
                if n == 1 {
                    std::thread::sleep(std::time::Duration::from_millis(800));
                }
                json!({ "raw": wire("Done.", &[]) })
            }
        }
        let (w, h) = (1280u32, 800u32);
        let mut a = app();
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.show_dock(DockTab::AiAssistant);
        a.ai_config.model = "fixture".into();
        a.ai_transport = Some(Arc::new(Slow(Mutex::new(0))));
        let click = |a: &mut App, t: Target| {
            a.hud.encode(w, h, &mut super::super::tests::mono).unwrap();
            let r = a.hud.chrome.as_ref().unwrap().frame().rect_of(&t);
            let r = r.unwrap_or_else(|| panic!("{t:?} not drawn"));
            a.click((r[0] + r[2]) / 2.0, h as f64 - (r[1] + r[3]) / 2.0);
        };
        a.hud.chrome_state.ai.message = "first".into();
        click(&mut a, Target::AiSend);
        assert!(a.ai_busy(), "the turn is in flight");
        assert!(a.hud.chrome_state.ai.busy);
        click(&mut a, Target::AiSend); // reads Cancel now
        assert!(!a.ai_busy(), "cancelled");
        let lines = a.hud.chrome_state.ai.lines.clone();
        assert!(
            lines.contains(&("status".into(), "Cancelled".into())),
            "{lines:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(900));
        settle(&mut a);
        assert!(
            !a.hud.chrome_state.ai.lines.iter().any(|l| l.1 == "Done."),
            "the cancelled turn's late reply is dropped"
        );
        // The conversation goes on after a cancel.
        a.hud.chrome_state.ai.message = "second".into();
        click(&mut a, Target::AiSend);
        settle(&mut a);
        assert!(
            a.hud
                .chrome_state
                .ai
                .lines
                .contains(&("assistant".into(), "Done.".into())),
            "{:?}",
            a.hud.chrome_state.ai.lines
        );
        // New Chat: an empty conversation, a fresh session on the next Send.
        click(&mut a, Target::AiNewChat);
        assert!(a.assistant.is_none());
        assert!(a.hud.chrome_state.ai.lines.is_empty());
        assert!(!a.hud.chrome_state.ai.settings_open);
        click(&mut a, Target::AiSettings);
        assert!(
            a.hud.chrome_state.ai.settings_open,
            "Settings sits in the same row"
        );
    }

    /// P-G4: Save validates first (Python `validated_config`): a bad endpoint or key
    /// variable keeps the settings open on that field with the reason, and nothing
    /// is saved; a loopback http endpoint is fine, a remote one needs HTTPS.
    #[test]
    fn save_validates_before_closing() {
        let mut a = app();
        a.hud.chrome_state.dock_tab = DockTab::AiAssistant;
        let saved = a.ai_config.clone();
        let try_save = |a: &mut App, endpoint: &str, env: &str| {
            if !a.hud.chrome_state.ai.settings_open {
                a.ai_action(&ChromeAction::AiToggleSettings).unwrap();
            }
            let p = &mut a.hud.chrome_state.ai;
            p.endpoint = endpoint.into();
            p.credential_env = env.into();
            a.ai_action(&ChromeAction::AiSaveSettings).unwrap();
            let p = &a.hud.chrome_state.ai;
            (p.settings_open, p.status.clone(), p.focus)
        };
        use narwhal_host_chrome::AiField;
        let (open, status, focus) = try_save(&mut a, "http://example.com/v1", "MY_KEY");
        assert!(open && status.contains("require HTTPS"), "{status}");
        assert_eq!(focus, Some(AiField::Endpoint));
        assert_eq!(a.ai_config, saved, "nothing applied");
        let (open, status, focus) = try_save(&mut a, "https://example.com/v1", "MY-KEY");
        assert!(open && status.contains("environment-variable"), "{status}");
        assert_eq!(focus, Some(AiField::CredentialEnv));
        let (open, status, _) = try_save(&mut a, "ftp://x", "K");
        assert!(open && status.contains("http:// or https://"), "{status}");
        a.ai_action(&ChromeAction::AiCancelSettings).unwrap();
        let (open, status, _) = try_save(&mut a, "http://127.0.0.1:1234/v1", "LOCAL_KEY");
        assert!(!open, "{status}");
        assert_eq!(a.ai_config.endpoint, "http://127.0.0.1:1234/v1");
    }
}
